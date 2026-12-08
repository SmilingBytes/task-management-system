# Banai v2: AI agent task orchestration board

A Kanban board for people and AI coding agents. Monitor task progress, manage agent teams, follow their collaboration and review the outcome, all from one interface: a keyboard-driven TUI, a browser, or a scriptable CLI, on Linux, macOS or Windows, installed natively or with Docker.

## Goal

Build a Kanban-based task management and AI agent orchestration system where the person can monitor task progress, manage agent teams, track collaboration, and review outcomes from a single interface.

- **One board** shows every task's progress; a **detail view** shows each task's agents, collaboration, blockers and outcome.
- **Human in the loop**: the person approves tasks before work starts and decides how much review is automated, per project.
- **Template-driven and extensible**: roles (agent templates), team templates, review templates and project settings are reusable across tasks, with built-in ones to start from.

## Summary

Rewrite Banai from scratch in Rust. Four big changes:

1. **herdr-core instead of tmux.** tmux (and the herdr CLI option from T-39) is removed. Banai becomes a client of [herdr-core](https://github.com/herdrdev/herdr-core) (`hc`), the same way the [herdr desktop app](https://github.com/herdrdev/herdr-app) is: the core runs the terminals and keeps them alive; Banai starts, lists, watches, attaches to and draws them itself.
2. **Agent teams from templates.** A team template fills a task's agent setup; the person edits it per task. Agents work in **Collaborate all** or **Handoff** mode, get only the context their role needs, report progress, and finish with a structured completion report.
3. **Automated review per project.** `Off`, `Auto` (default) or `Review only`. A review template checks finished work; success and failure templates run on the result. Plus a built-in code review view and external review tools such as `tuicr`.
4. **Web, Docker and all platforms.** The same board, agents, terminals, Inbox and Monitor in the browser (`banai serve`), secure by default; a Docker image; native Linux, macOS and Windows. Every agent's working time and tokens are tracked exactly.

## Goals

1. **Task workflow**: a rewrite agent turns plain-words requirements into structured tasks. The person reviews them and moves approved ones to **Ready**, then assigns an agent team from a template. Agents do the work, report progress, talk and log, and move the task to **Review** when done. After a successful review the task moves to **Done**, as the project's review mode says.
2. **Project types**: `standalone`, `fullstack` (a task's scopes: frontend, backend or both), `microservices` (a task's scopes: one or more services). Agents get the project, repository and scope context they need.
3. **Agent teams and collaboration**:
   - pick a team template per task; it fills the task's agent setup with its instructions;
   - add, edit, remove and customise agents per task;
   - two modes: **Collaborate all** and **Handoff**;
   - agents may start empty and wait for a handoff;
   - each agent gets only the context and instructions for its role, not the whole brief.
4. **Progress and Needs You**: agents keep progress and activity logs current. Permission requests, questions and blockers land in **Needs You**. On completion, agents give a structured completion report.
5. **Automated review**: `Off`, `Auto` or `Review only` per project, with configurable, reusable review, success and failure templates, and several built-in ones.
6. **Inbox**: the person is notified when a task completes, with a short summary and a link to the task.
7. **Code review**: a built-in diff view of the agents' changes, and external review tools (such as `tuicr`) through configurable integrations.
8. **Runtime and access**:
   - Start, attach, detach and resume agents inside Banai through herdr-core.
   - Separate task shells.
   - A Monitor view of all agents.
   - Exact working time and tokens.
   - TUI, web and CLI on Linux, macOS, Windows and Docker.
   - Secure by default.
9. **Keep from today**: git worktrees for agents, evidence checks, acceptance criteria, pluggable runners, never pushing.

## Non-goals

- No cloud service and no multi-person accounts: one owner per install. (Sharing with a team is a later version.)
- Still one binary (web assets built in), one SQLite file, and one data folder (attachments, avatars, transcripts).
- No import of old data. v2 starts with a fresh database.
- No automatic push, merge to remote, or PR creation. `Done` may merge locally if the project says so; nothing leaves the machine.
- No agents inside WSL on Windows in v2; Windows uses the native herdr-core. WSL support comes in a later version.

## Technology

| Part | Choice |
|---|---|
| Language | Rust (stable, edition 2024) |
| Terminals | herdr-core (`hc`): Banai is a client of it, built the way herdr-app is built |
| Terminal emulation | libghostty-vt, the emulator herdr-app and herdr-core use, through a `ghostty-sys` crate (Ghostty as a git submodule, built with Zig, bindings by bindgen) |
| TUI | ratatui + crossterm; terminal panes are drawn from libghostty-vt frames into ratatui cells |
| Web server | axum (HTTP + WebSocket), started by `banai serve` |
| Web app | TypeScript + React + Vite, built at compile time and embedded in the binary |
| Images | `image` (decode, validate, re-encode), `ratatui-image` (draw images in the TUI: kitty, iTerm2, Sixel, half-block fallback), `arboard` (read images from the OS clipboard on Linux X11/Wayland, macOS, Windows) |
| Browser terminal | ghostty-web (libghostty-vt compiled to WebAssembly, xterm.js-style API), so the browser draws agents like the TUI and herdr-app; xterm.js as fallback. Confirm in the spike. |
| Packaging | native binary (`cargo install`, release builds) and a Docker image + `compose.yaml` |
| Storage | SQLite via rusqlite (bundled) |
| CLI | clap |
| Config | TOML |

Code layout: one Cargo workspace, one `banai` binary.

| Crate | Holds |
|---|---|
| `banai-core` | domain, services, SQLite store, herdr-core client, usage readers, auth |
| `banai-tui` | the TUI |
| `banai-web` | HTTP/WebSocket API and the embedded web app |
| `banai` | CLI entry point (`banai`, `banai serve`, `banai watch`, ...) |

TUI, CLI and web all call the same `banai-core` services, so a rule (e.g. "only a person approves") is written once.

Build needs Zig (the version Ghostty pins) in addition to Rust, as herdr-app does. `just`/CI install it.

## Platforms

Banai v2 runs natively on Linux, macOS and Windows (Windows from phase v2.2), on the same targets herdr-core ships for. Docker is a fourth way to run it on any of them.

| OS | Architectures | herdr-core endpoint | Default shell for task shells |
|---|---|---|---|
| Linux | x86_64, aarch64 | Unix socket | `$SHELL`, else `/bin/sh` |
| macOS | aarch64 (Apple Silicon), x86_64 | Unix socket | `$SHELL` (zsh) |
| Windows 10 1803+ | x86_64 | named pipe | PowerShell 7, else Windows PowerShell |

Windows on ARM is not supported until herdr-core ships for it.

How each part stays portable:

- **Core connection**: always through `hc connect` (stdin/stdout), as herdr-app does, so Banai never deals with Unix sockets vs named pipes itself.
- **Finding the core**: herdr-app's rules per OS: `hc`/`hc.exe`, `PATHEXT` order on Windows (an earlier `hc.cmd`/`hc.ps1` must not win), the login shell's `PATH` on macOS and Linux (apps started from a launcher do not get it), usual install folders per OS.
- **Installing the core**: the core's own installer: `install.sh` on Linux/macOS, `install.ps1` on Windows.
- **Folders**: OS-standard locations via the `directories` crate.
  - Linux: `~/.config/banai`, `~/.local/share/banai` (XDG variables honored).
  - macOS: `~/Library/Application Support/banai`.
  - Windows: `%APPDATA%\banai` (config), `%LOCALAPPDATA%\banai` (data).
  - Overridable with `BANAI_HOME`.
- **Terminal input on Windows**: libghostty-vt honors win32-input-mode (`CSI ?9001h`) from the core's first paint, as herdr-app does, so keys reach ConPTY programs correctly.
- **TUI**: crossterm works in Windows Terminal, macOS Terminal/iTerm2/Ghostty and Linux terminals. Reserved keys are configurable: on macOS, `alt` keys need "Option as Meta", so each reserved key also has a `ctrl-q` prefix form (`ctrl-q 1` = tab 1).
- **Commands**:
  - Evidence and runner commands are argument lists, not shell strings, so quoting does not differ by OS.
  - When a shell line is needed, it runs in the OS shell (`sh -c` or PowerShell `-Command`).
  - Runner config may set per-OS commands (`command.windows = [...]`).
- **Paths**:
  - Always `PathBuf`, never string joins with `/`.
  - Agent and shell names stay ASCII kebab on every OS.
  - Worktrees on Windows are created with `core.longpaths=true` and short folder names under the data folder.
- **Runner records**: usage and transcript readers look in each OS's runner folder (e.g. `%USERPROFILE%\.claude\projects` on Windows).
- **File protection**: the database, config and tokens are owner-only (`0600`/`0700` on Unix, owner-only ACL on Windows).
- **Desktop notifications**: `notify-rust` (libnotify on Linux, Notification Center on macOS, toast on Windows).
- **Process cleanup**: herdr-core ends terminals per OS (hang-up on Unix, job objects on Windows); Banai never kills processes itself.
- **Windows with WSL**: v2 uses the native Windows core. Running agents inside WSL (herdr-app supports a core in WSL) is a later version.
- **Builds and CI**:
  - CI builds and tests on `ubuntu-latest` and `macos-latest` from the first commit; `windows-latest` joins in v2.2 (a Windows build-only job runs from the spike on, to catch breakage early).
  - Release artifacts: Linux x86_64/aarch64 (static), macOS aarch64/x86_64, Windows x86_64 (`.zip` with `banai.exe`).
  - Installers: `install.sh` (Linux/macOS) and `install.ps1` (Windows). Homebrew, Scoop and winget come later.
  - Zig cross-targets follow herdr-app's `ghostty-sys` table.

## How Banai uses herdr-core (copied from herdr-app)

herdr-core is a separate program, not a library: its crate is binary-only and unpublished, and "core draws nothing". herdr-app, the official desktop client, does not link it either. It talks to the running core and draws every terminal itself. Banai copies that design piece by piece, so agents in Banai look and behave as they do in herdr-app.

What herdr-app does (from its source: `src/hc.rs`, `src/vt.rs`, `src/core_bin.rs`, `src/setup.rs`, `src/keys.rs`, `docs/labels.md`) and what Banai does with it:

| herdr-app | Banai |
|---|---|
| **Finds the core** (`core_bin.rs`): `core` path in settings, then `PATH`, then the login shell's `PATH`, then usual install folders (`~/.local/bin`, Homebrew, mise, Nix, cargo). A candidate counts only if `--version` prints `hc …`. Does not ship its own core. | Same search order, same `--version` check. `core` path setting in Banai config. |
| **Setup screen** (`setup.rs`) instead of the main window until a usable core runs: none found -> "install it for me" (the core's own installer) or pick a file; too old or missing a method -> `hc update` (terminals kept); newer protocol generation -> update the app. | Same three states as a full-screen Banai setup view. `banai doctor` prints the same checks. |
| **One framed connection** (`hc.rs`) through `hc connect` (stdin/stdout): JSON-RPC on channel 0, each attached terminal's bytes on its own channel. | Same: one `hc connect` child per Banai process, framed mode, credit flow control. |
| **Compatibility check on `hello`**: protocol generation, minimum core version, and a `USES` list of every method the app calls (`terminal.run`, `terminal.list`, `terminal.kill`, `terminal.label`, `terminal.attach`, `terminal.keep`, `doc.get`, `doc.set`, `events.subscribe`). | Same check with Banai's own `USES` list (adds `terminal.send`, `terminal.read`, `terminal.interrupt` if used). |
| **Reconnects** when the connection drops: the core restarts, programs survive, so it reattaches. | Same. A dropped connection never marks an agent as dead; only core `finished` events do. |
| **Events** (`EventLines`): `events.subscribe` snapshot + `seq`-ordered events, `missed` -> fresh snapshot. | Same, filtered by label `banai=1`. Drives the Agents tab, task cards and Inbox in real time. |
| **Terminal view** (`vt.rs`): libghostty-vt fed with the relayed bytes, read back as frames (unchanged rows reused), keys and mouse encoded by Ghostty, theme colors with a contrast fix, selection, search, kitty graphics. | Same emulator and approach; frames drawn into ratatui cells; kitty graphics placements drawn as images (see Images). Keys and mouse encoded by libghostty-vt, so programs get exactly what a real terminal sends. Theme colors come from the Banai theme. |
| **Status from the program** (OSC 7501), names and icons from its 7501 `app` or its `argv` (`programs.rs`). | Same. Runner table maps 7501 `app` (`claude-code`, ...) to Banai runner names. |
| **Shared "seen" and "pinned" labels** (`docs/labels.md`): `herdr.seen=<turn>` written once per turn while a person really looks at the agent; `herdr.pinned=1`. Display rule: `blocked`/`error` = needs you, `working` = working, otherwise **done** if `turn > herdr.seen`, else **idle**. | Same labels and same rule. Looking at an agent in Banai clears its "done" in herdr-app too, and the other way round. Banai's own labels use the `banai.` prefix. |
| **Keys** (`keys.rs`): prefix-free; plain `ctrl`+letter always goes to the program; app keys live on other modifiers; a `terminal` action hands a key to the program; keys file reloaded live. | Same rule: while a terminal has focus, every key goes to it except Banai's few reserved keys (default `ctrl-q` back to board, `alt-1..9` tabs, `alt-arrows` between panes, `alt-v` paste image), all set in `keys`. |
| **App state in core documents**: layout per machine via `doc.get`/`doc.set`. | Pane layout per task in document `banai` (optional). Projects, tasks, crews, messages, inbox and events stay in SQLite. |

Not copied from herdr-app: the GPUI desktop window, JavaScript mods, spaces and tabs. Banai is a TUI and its tabs are Banai's own.

The first milestone is a spike that proves this stack end to end (see Milestone 0).

## Domain model

### Project
- Name, key (used in task IDs, e.g. `BAN-12`), default branch, default runner.
- **Type**, one of:

  | Type | Repositories | Task scopes | Agent scope prefix |
  |---|---|---|---|
  | `standalone` | one repository | none (no stack options shown) | none |
  | `fullstack` | backend + frontend repositories | `fe`, `be` or both | `be-` / `fe-` |
  | `microservices` | one entry per service | one or more services | the service key, e.g. `auth-` |

- **Services** (`microservices` only): key (1-8 lower-case letters/digits, unique in the project, e.g. `auth`, `billing`), name, repository path, optional subfolder (for a monorepo), default branch, and a short context note (what it owns, how to run and test it) given to its agents.
- **Project settings** (reusable defaults for every task; a task may override them):
  - available team templates (one or more) and the default one;
  - review mode (`off`, `auto` (default), `review-only`), review template, success template, failure template, max review rounds (default 3);
  - Done action: `none` or `merge-locally`;
  - default branch strategy (`shared-aware` (default), `shared`, `per-agent`; see Git branches and worktrees);
  - evidence commands per repository or service;
  - external review tools enabled for this project.
- The type can change later (e.g. `standalone` to `fullstack`, or new services added). Existing agents keep their saved names; see Agent naming.

### Role (agent template)
- Reusable definition of one kind of agent, shown like a team member. Built-in: `writer` (the rewrite agent), `developer`, `tester`, `reviewer`, `lead`, `pm`, `security-reviewer`, `docs-writer`, `release-notes`; the person can copy, edit and add more.
- Fields:
  - **Role** key: 1-24 lower-case letters or digits, starting with a letter (used in agent names and placeholders).
  - **Identity**, so the role looks like a person:
    - **Display name**: a human name, e.g. "Maya" for `developer`, "Theo" for `tester` (1-32 characters, any language).
    - **Avatar**: an uploaded PNG, or a built-in icon from Banai's icon set.
    - **Color**: hex color or a theme color name. Used for the avatar ring, name and pane borders.
    - Built-in roles ship with a name, an icon and a color; the person can change all three.
  - **Instructions** (markdown): what it does, what it must not do, how it reports, when it hands off. May use placeholders (below).
  - **Context**: which parts of the task it receives. Default `scoped` (shared part + its scope + its role's notes); `full` for leads and reviewers.
  - **Start**: `now`, or `on-handoff` (created, but started only when a handoff arrives; the handoff becomes its first prompt). An agent with empty instructions and `on-handoff` is a pure "waits for work" agent.
  - **Defaults**: runner, model, scope (`be`, `fe`, service key, or any).
  - **Permissions**: edit code or read only; may submit (move to Review); may message the person.
- Stored as files in `templates/roles/` (avatar PNGs next to them); built-ins are replaced on update unless the person copied or edited them.

### Runner
- A program that runs an agent: command (argument list, per-OS override), resume command, models, usage reader, status hooks.
- **Identity**: display name, icon (built-in SVG/PNG, or a PNG the person adds), a one-cell glyph for the TUI (Nerd Font, with a plain-text fallback), and a color.
- Matched to a live terminal by its configured key, or by the OSC 7501 `app` it reports (e.g. `claude-code` -> `claude`), the way herdr-app's `programs.json` names programs.
- **Built-in**: `claude` (Claude Code), `codex` (Codex CLI), `opencode`, `pi`, `omp`, `gemini` (Gemini CLI), `aider`, plus `shell` for task shells. Built-in icons are simple marks; brand logos are used only where their terms allow.
- **Capabilities**, declared in config; Banai turns features on or off from them, so a new runner is config, never code:
  - `resume` (command to reopen a conversation);
  - `status` (`osc7501`, `hooks` or `none`);
  - `usage` (reader name or `none`);
  - `image_paste` (`path`, a custom format, or `none`);
  - `models` (list);
  - `preapprove`: how to let the agent run `banai agent ...` without a permission prompt (see Pre-approved Banai commands).
- `banai runner check <key>` starts the runner in a scratch folder and tests each declared capability, reporting what works.
- **Configurable and appendable**: any built-in field can be overridden, and new runners added, in config:

  ```toml
  [runners.mytool]
  name = "My Tool"
  command = ["mytool", "--prompt-file", "{prompt_file}"]
  icon = "~/.config/banai/icons/mytool.png"
  glyph = "󰚩"
  color = "#7c3aed"
  app = "mytool"      # its OSC 7501 app name, if it reports one
  [runners.mytool.capabilities]
  resume = ["mytool", "--continue"]
  status = "none"
  usage = "none"
  image_paste = "@{path}"
  ```

### How roles and runners appear
- **Everywhere an agent appears** (board cards, task detail, agent detail, Agents, Monitor, Inbox, messages, review history, split-view pane titles), it is shown as: role avatar + display name, role key, runner icon, saved agent name, state. Example: `[avatar] Maya · developer · [claude] be-developer-feature-login · working`.
- **Web**: the avatar PNG or icon at full quality, in a circle ringed with the role color; the runner icon as a small badge on the avatar's corner.
- **TUI**:
  - The avatar is drawn as an image where the terminal supports it (kitty graphics, iTerm2, Sixel; via `ratatui-image`), in detail views and the Roles view.
  - Everywhere else, and in terminals without image support, it falls back to the role's built-in icon glyph (or the display name's initials) in the role color.
  - The runner is shown as its glyph in the runner color.

### Team template
- Global, reusable, not tied to a project. Projects pick which ones they offer.
- Name, **collaboration mode**, team instructions (markdown, placeholders allowed), and a list of **slots**. A slot is: role, count, and optional overrides (runner, model, scope, extra instructions).
- Built-in team templates, for example:

  | Template | Mode | Slots |
  |---|---|---|
  | `solo` | collaborate-all | developer |
  | `build-test` | handoff | developer -> tester |
  | `build-test-review` | handoff | developer -> tester -> reviewer |
  | `fullstack-feature` | collaborate-all | lead, be developer, fe developer, tester |
  | `lead-splits` | collaborate-all | lead, developer x2, tester |

- Using a team template on a task **copies** it into the task's **crew**. Editing the crew never changes the template; editing the template never changes a running crew.

### Collaboration modes
- **Collaborate all**: every agent starts at once (except `on-handoff` agents), sees the whole crew roster, and may message any crew member. Good for leads coordinating several developers.
- **Handoff**: the team defines an order (`developer -> tester -> reviewer`; a step may fan out to several agents). An agent receives work only through a `handoff` message and sends results only to its next step (or back one step with `rework`). Agents after the first start `on-handoff`. Questions to the person are always allowed.
- Both modes record every message in the task thread.

### Placeholders
Used in agent and team instructions; resolved to saved agent names when a prompt is built.

| Placeholder | Resolves to |
|---|---|
| `{{developer}}` | every `developer` agent on this task |
| `{{be-developer}}`, `{{auth-developer}}` | `developer` agents with that scope |
| `{{developer-2}}` | the second `developer` agent on this task |
| `{{next}}` / `{{previous}}` | the next / previous step (handoff mode) |
| `{{task}}` | the task ID, e.g. `BAN-12` |
| `{{you}}` | the person (Needs You / Inbox) |

A placeholder for a role the crew lacks is a warning at start. Malformed placeholders are an error on save.

### Crew (per task)
- The task's actual agents, created from a team template or from scratch.
- Before start and at any time after, the person can add, edit (runner, model, scope, instructions, start mode), or remove agents, and change the mode.
- Saved in the task; the task detail shows every agent ever created for it, by saved name.

### Task
- ID, title, project, priority, labels, branch.
- **Scopes**: none (`standalone`), `fe`/`be`/both (`fullstack`), or a list of services (`microservices`). The task branch is created in each repository its scopes cover.
- **Brief**, written by the rewrite agent from plain words, in parts so each agent can get only what it needs:
  - shared: goal, constraints, acceptance criteria, definition of done;
  - per scope: what changes in `be`, `fe` or each service;
  - per role (optional): notes for testers, reviewers, etc.
- Crew, with the team template it came from.
- Status (Kanban columns): `Backlog -> Ready -> In progress -> Review -> Done`, plus `Blocked` and `Cancelled`.
- Progress (0-100 and a one-line current step), activity log, subtasks (a lead may split work into subtasks for single agents).
- **Completion report** (see below) and **review history** (each review round with verdict and feedback).

### Agent
- One running (or past) AI session for one crew member on one task.
- Saved name, role, scope (`be`, `fe`, service key, or none), runner, model, worktree path(s), herdr-core terminal, state (`waiting-handoff`, `starting`, `working`, `needs-you`, `idle`, `done`, `failed`, `stopped`).
- Can be attached, detached, resumed and restarted. Resume reopens the runner's own conversation where the runner supports it.
- **Starting prompt** = role instructions + team instructions + the brief parts its context setting allows (shared, its scope's part, its role's notes) + repository/service context for its scope (paths, branch, service note, evidence commands) + crew roster by saved name (only next/previous step in handoff mode) + the branch note (with `shared-aware`: who else works in the same branch and worktree, and the rules for sharing it) + Banai agent commands. `banai agent brief --full` exists for agents whose context is `full`.

### Agent naming
- Pattern: `[<scope>-]<role>-<branch>[-<n>]`, lower-case kebab; the most important, shortest identity first.
  - `<scope>`: `be`/`fe` in a `fullstack` project, the service key in a `microservices` project; nothing in `standalone`. Decided by the project type **when the agent is created**.
  - `<branch>`: task branch with `/` and other symbols turned into `-` (`feature/login` -> `feature-login`).
  - `<n>`: only when the name is already taken; first is bare, then `-2`, `-3`.
- At most 32 characters, so the saved name is also the herdr-core terminal name: the `<branch>` part is cut to fit (scope, role and number are never cut).
- Examples:

  | Project | Agent | Name |
  |---|---|---|
  | standalone | developer on `feature/login` | `developer-feature-login` |
  | standalone | second developer, same task | `developer-feature-login-2` |
  | fullstack | backend developer | `be-developer-feature-login` |
  | fullstack | frontend tester | `fe-tester-feature-login` |
  | microservices | developer on service `auth` | `auth-developer-feature-login` |
  | any | reviewer with no scope | `reviewer-feature-login` |

- **Names are saved, not computed.** Stored with the agent when it is first created and never changed. Attach, resume, messages, CLI and placeholders always use the saved name.
- **Unique across all saved names** (all projects, past and present), so a name always points to one agent and one conversation.
- **Type change example:** project `api` is `standalone`; task `feature/login` has `developer-feature-login` (done) and `tester-feature-login` (running). The project becomes `fullstack`. Then:
  - both existing agents keep their names; attach and resume reconnect to them; their history stays in the task;
  - a new backend developer on that task is created and saved as `be-developer-feature-login`;
  - the task detail lists all three under their own names.

### Shell
- A plain terminal opened by the person for a task. Not an AI session, not part of the crew, never receives agent messages.
- Name pattern: `[<scope>-]shell-<branch>[-<n>]`, saved like agent names, e.g. `shell-feature-login`, `auth-shell-feature-login`.
- Opens in one of the task's scope worktrees or in a chosen agent's worktree. External review tools also run as task shells.
- Listed under its task in its own section, apart from agents. Output is logged like an agent's.

### Completion report
Required when the crew submits the task (`banai agent submit`); each section must be filled or say `none` explicitly:

1. **Summary**: short, user-facing description of what changed.
2. **Configuration changes**: env vars, settings, migrations, feature flags.
3. **Important notes**: risks, limits, follow-ups.
4. **Manual steps**: anything a person must do.
5. **Release to production**: how to release it (order, commands, checks, rollback).

Shown at the top of the task detail and in the completion Inbox item.

### Review templates
- A review template is a team template used for automated review (built-in: `code-review`, `code-and-security-review`, `test-and-review`). Its agents get the brief, the diff and the completion report, and end with `banai agent verdict pass|fail --feedback "..."`.
- **Success templates** run after a pass (built-in: `none`, `release-notes`, `changelog-and-docs`).
- **Failure templates** run after a fail (built-in: `send-back-to-crew` (default: feedback goes to the original agents), `fresh-fixer` (a new developer agent gets the feedback)).
- All three are configurable and reusable, chosen in project settings and overridable per task.

### Message
- Agent-to-agent or agent-to-person, inside a task thread. Kinds: `handoff`, `rework`, `question`, `answer`, `decision`, `note`.
- Addressed by saved agent name or placeholder; checked against the crew's mode. Agents send and read with `banai agent send` and `banai agent inbox`.

### Inbox item
- Sent by an agent (or by Banai) to the person.
- Kinds: `permission`, `question`, `blocked` (these three form **Needs You**), `completed`, `review-failed`, `failure`, `summary`, `fyi`.
- Links to its project, task and agent; opening it jumps to the task detail (or the agent). Has read/unread, snoozed, done.

### Event (audit log)
- Append-only record of every change: who (person, agent or Banai), what, when, before/after.
- Events are also what hooks and `banai events --follow` receive, in the same versioned JSON as API v1.
- Covers task edits, status moves, crew changes, messages, decisions, evidence runs, review rounds and verdicts, agent and shell start/stop, cost, project setting changes.

### Ready for later features
Fields stored from v2.0 but not shown in the UI, so team sharing and remote machines need no data migration later:
- every record and event carries an **actor** (a person ID; v2 has a people table with one row);
- agents, shells and repository paths carry a **machine** (always `local` in v2; later a herdr-core machine name).

## Git branches and worktrees

- **Unit of sharing**: a branch and its worktree belong to a **scope**, i.e. a stack (`be`, `fe`) or a service. In `standalone` projects the whole repository is one scope. Services living in the same monorepo share one branch and worktree.
- **Branch strategy**, chosen per task on the start page (crew dialog), default from project settings:

  | Strategy | Branches and worktrees | What agents are told |
  |---|---|---|
  | `shared-aware` (default) | one task branch and one worktree per scope; every code-editing agent of that scope works in it | first prompt names the other agents in the same branch/worktree (saved names and roles) and the sharing rules |
  | `shared` | same as `shared-aware` | nothing about the others |
  | `per-agent` | each agent gets its own branch `<task-branch>--<agent-name>` and worktree; Banai merges it into the scope's task branch on handoff and on submit | nothing needed; a merge conflict becomes a Needs You item |

- The start page shows, per scope, which agents will share a branch, and an **"Tell agents they share the branch"** switch. On = `shared-aware`, off = `shared`; the third option is `per-agent`.
- **Sharing rules** in the `shared-aware` first prompt:
  - announce which files or area you are changing (`banai agent send --to {{be-developer}} --kind note`);
  - pull in others' commits before committing, and commit only your own changes;
  - never reset, stash, rebase or force-change others' work;
  - ask before large moves or renames.
- Agents added later get the same note, and the agents already working get a `note` message that a new agent joined their branch.
- Read-only agents (reviewers) read the scope's worktree; they never get their own branch.

## Task flow

1. **Write**: the person describes the need in plain words; the rewrite agent (built-in `writer` role, run as a short-lived herdr-core terminal on a configurable runner, returning the task as structured data through `banai agent draft`) writes the structured task (brief parts, criteria, scopes). The task is in **Backlog**.
2. **Approve**: the person reviews and edits the task and moves it to **Ready**.
3. **Assign**: the crew dialog opens:
   - pick a team template from the project's available ones (default preselected);
   - edit the crew: add, edit or remove agents, change mode, scopes, runner, model;
   - choose the branch strategy (and the "tell agents they share the branch" switch);
   - preview the agent names that will be created, and which agents share each branch.
4. **Start**: Banai saves each agent name, creates the task branch and worktree(s) per scope of the task following the branch strategy, and starts the `now` agents in herdr-core. Task moves to **In progress**.
5. **Work**: agents follow their mode.
   - They keep progress and the activity log current (`banai agent progress`, `log`, `decide`).
   - They hand off or message each other.
   - Evidence is run by Banai on the agent's machine with herdr-core `exec` (same for local, Docker and remote); failing evidence blocks submit.
6. **Needs You**: permission prompts (runner reports `blocked`), questions and blockers create Needs You items. A question gets a text answer, delivered to the agent. A **permission** item opens the agent's terminal (attach or peek), because a runner's permission dialog is answered with keys in that terminal.
7. **Submit**: the agent allowed to submit sends the completion report. It is accepted only when every acceptance criterion is met and evidence passed. Task moves to **Review**; a `completed` Inbox item carries the summary and a link to the task.
8. **Review**, by the project's review mode:

   | Mode | Pass | Fail |
   |---|---|---|
   | `off` | - (no automated review; the person decides) | - |
   | `auto` (default) | run success template, move to **Done** | run failure template, back to **In progress** with feedback |
   | `review-only` | run success template, stay in **Review** for the person | run failure template, back to **In progress** with feedback |

   - After `max_review_rounds` failures (default 3), Banai stops looping, keeps the task in **Review** and sends a Needs You item.
   - Every round, its verdict and its feedback are saved in the review history.
9. **Person review** (when the task waits in Review): the code review view or an external tool. Then **Approve** (Done) or **Request changes** (feedback to chosen agents, back to In progress).
10. **Done**: the project's Done action runs (`none` or `merge-locally`). Nothing is pushed.

## Configuration

Three layers; a higher layer wins:

1. **Built-in**: shipped with Banai (roles, team and review templates, runners).
2. **Global**: the person's config folder (`config.toml`, `roles/`, `teams/`, `review/`, `runners/`).
3. **Project config**: the `.banai/` folder committed in the project's repository (`project.toml`, `roles/`, `teams/`, `review/`, `hooks.toml`). A cloned repository brings its own setup.

- **Combining**: a role or template file with the same name replaces the lower one whole; `project.toml` and `config.toml` merge key by key.
- **Format version**: every file starts with `version = 1`. Banai migrates older versions in memory and offers to rewrite the file.
- **Live state stays out of git**: tasks, agents, messages, usage and attachments live only in Banai's database and data folder.
- **Trusted commands**: commands from a project config (hooks, before-hooks, evidence commands, runner commands) run only after the person approves them. The approval is stored with a hash of the command and its file; any change asks again. Global and built-in config is always trusted. Until approved, the project works but those commands are skipped and a Needs You item explains why.
- Reloaded live when files change; an invalid file is reported in Needs You and the last good version stays in use.

## API and extensibility

- **API v1**: one HTTP + JSON API (and a WebSocket for live events and terminal streams) used by the web app, the remote CLI, scripts and future clients.
  - The OpenAPI schema is generated from the Rust types and committed. CI fails on any change that would break a v1 client (same rule as herdr-core's `released.openrpc.json`).
  - CLI `--json` output and hook payloads use the same schemas.
- **CLI and TUI** on the same machine call `banai-core` directly (fast, works without `banai serve`). With `--server URL` or `BANAI_SERVER`, the CLI uses API v1 with an API token.
- **Event stream**: `banai events --follow --json` (and the API's WebSocket) for scripts and tools.
- **Hooks** (`hooks.toml`, global or project config):

  ```toml
  [[hook]]
  on = "task.moved"                      # any event name
  command = ["./scripts/notify.sh"]      # gets the event as JSON on stdin
  timeout = 30

  [[before]]
  on = "task.move"                       # task.move, agent.start, task.submit, done.merge
  command = ["./scripts/check-ready.sh"] # exit 0 = allow, other = stop (stdout shown as the reason)
  ```

  - **After hooks** run after the event, never block Banai, and time out after 30 s by default. Failures are logged and shown in Activity.
  - **Before-hooks** can stop four actions: status moves, agent starts, submits and Done merges. They can stop an action, never change it, and cannot override person-only rules.
  - A before-hook that fails to run, crashes or times out (default 30 s) **blocks** the action. A Needs You item shows its output and lets the person retry or override once. Agents can never override.
- **Later**: plugins (on top of hooks and API v1), and a herdr-app mod showing Needs You and the board inside herdr-app.

## Pre-approved Banai commands

Agents report through `banai agent ...` shell commands (ADR 0002). Without pre-approval, runners such as Claude Code would ask the person to approve every one, which would flood Needs You. Banai pre-approves exactly those commands, and nothing else, every time it starts an agent.

- **Only `banai agent ...`**: the rule matches the `banai agent` prefix only. Other `banai` commands, and any other shell command, keep the runner's normal permission prompts.
- **Per agent, not global**: the approval is passed when the agent starts (command-line flag or a settings file in its worktree). The person's own runner settings (`~/.claude/settings.json` etc.) are never changed.
- **Settings files stay out of git**: a file Banai writes into a worktree (e.g. `.claude/settings.local.json`) is added to `.git/info/exclude`, and an existing file of the same name is merged, never overwritten.
- **Safe even when approved**: what each command may do is still checked in `banai-core` against the agent's token (its own task, its role's permissions). Approval removes the prompt, not the checks.
- **Same `banai` on every agent's `PATH`**: Banai puts its own binary folder first on the agent's `PATH`, so the approved prefix matches the binary that runs.
- **Per runner**, declared as the `preapprove` capability:

  | Runner | How (built-in default) |
  |---|---|
  | `claude` | `--allowedTools "Bash(banai agent:*)"` on the start command |
  | `codex` | its command-approval rules for the `banai agent` prefix |
  | `opencode` | its permission config: `bash` pattern `banai agent *` = `allow` |
  | `gemini` | its allowed-tools setting for `run_shell_command(banai agent)` |
  | others | `none`: Banai warns at start that the person will see prompts |

  Exact flags and files for each runner except Claude Code are confirmed in the spike and by `banai runner check`.

## Agent runtime (herdr-core client)

- **Setup**: see the setup screen above. Banai opens its main view only once a usable core is connected.
- Each agent and shell is one herdr-core terminal. The terminal name is the saved name. Labels: `banai=1`, `banai.task=<task id>`, `banai.kind=agent|shell`, `banai.name=<saved name>`, and `herdr.seen=0` on start (as herdr-app does).
- **Start**: `terminal.run` with the runner command in the agent's worktree, `keep`, no parent, with `banai agent ...` pre-approved (see Pre-approved Banai commands). Environment carries `BANAI_AGENT=<saved name>` and `BANAI_TASK=<task id>`.
- **Attach**: the terminal opens inside Banai's frame, full width, with Banai's tab bar and a one-line status bar (task, agent, status, Inbox count) kept on screen. It is drawn through libghostty-vt, so colors, cursor, mouse and wide characters match herdr-app, and images programs draw with kitty graphics are shown (see Images). `ctrl-q` (configurable) goes back.
- **Split view**: several terminals of a task in a grid, same drawing. The focused pane is an active viewer (types, sets the size); the others attach as `observe` viewers and never resize the program.
- **Preview**: the Agents tab shows the selected agent's live screen in a side pane (observe viewer).
- **Detach**: CLOSE on the stream. The terminal keeps running in the core.
- **Resume**: a stopped agent reopens under the same saved name with the runner's resume command (or OSC 7577 when the runner gives one).
- **Status**: OSC 7501 when the runner reports it (Banai installs runner hooks where the runner allows), plus Banai's own reports (`banai agent progress`, `submit`) and core `finished`/`lost` events. Shown with the herdr-app rule (needs you, working, done, idle).
- **Messages between agents**: `banai agent send` writes the message to SQLite, then delivers it with `terminal.send` (which waits for a person's half-typed draft). Agents use Banai commands, not raw `hc send`, so every message is recorded.
- **Delivery to busy agents**: messages and handoffs are queued and delivered when the agent is idle (herdr-core `send --if idle`, retried on each status change). The person's messages can choose **interrupt now** (`terminal.interrupt`, then send). Queued messages show in the agent detail.
- **Background work**: herdr-core keeps terminals alive, so Banai has no session daemon. Jobs that must run while the TUI is closed (token limit, Inbox items from core events, idle alerts, transcripts) run as `banai watch`, itself a kept herdr-core terminal named `banai-watch`. The TUI starts it if it is not running.
- **Works with herdr-app**: Banai's agents also show in herdr-app's agent list (same core); seen and pinned state is shared through labels. Banai never changes terminals it did not start (no `banai=1` label).
- **Later, for free**: herdr-core machines (`--on box`) could run agents on another host. Not in v2.

## Images

Any image in Banai can be viewed inside Banai, and the person can paste a copied clipboard image anywhere they can type.

### What the stack gives, and what Banai adds

| Piece | Kitty graphics | Sixel | Clipboard images |
|---|---|---|---|
| herdr-core | relays the bytes; answers terminal queries | relays the bytes | `terminal.put_*` uploads files to the terminal's machine |
| libghostty-vt | **parses** kitty graphics and reports placements; leaves PNG decoding to the embedder (herdr-app decodes them in `vt.rs`) | **not supported**: Ghostty does not implement Sixel | none: an emulator does not read the clipboard |
| Banai (adds) | decode with `image`, draw with `ratatui-image` (TUI) and on the ghostty-web canvas (web) | not parsed (see below) | `arboard` (TUI), browser paste and drop events (web), Banai's image store |

### Image store
- Every image Banai knows about is an **attachment**: file stored once by content hash in Banai's data folder, plus a record with ID, task, source, who added it (person or agent name), format, size, width × height, caption, and time.
- **Sources**:
  - pasted or dropped by the person;
  - attached by an agent (`banai agent attach shot.png --caption "login page after fix"`), e.g. test screenshots as evidence;
  - captured from a terminal (an image a program drew with kitty graphics, saved with "save image");
  - image files changed in the task's diff (before and after, read from git, not copied until opened).
- Referenced in text as `![caption](attachment:ID)`: works in task requests, briefs, messages, Needs You answers, review comments, and completion reports.
- **Validation for every image**:
  - PNG, JPEG, GIF or WebP, checked by decoding, not by file name;
  - at most 10 MiB and 8192 × 8192 (configurable);
  - re-encoded in the same format, which drops metadata (EXIF location included).

### Viewing images
- **Inline**: thumbnails next to the text that references them (task detail, messages, Inbox, completion report, review history, code review).
  - In the TUI, thumbnails show only on terminals that can draw images. Elsewhere they appear as a chip, `[img login-page.png 1280×720]`.
- **Viewer**: `enter` on a thumbnail or chip (click on the web) opens the image full-size inside Banai.
  - **Controls**: fit to screen / 100%, zoom and pan; next and previous through all images of the task.
  - **Info**: size, source, agent, time, caption.
  - **Actions**: copy to clipboard, save as, send to an agent, open in the system viewer (`xdg-open`, `open`, `start`).
  - **TUI**: drawn with `ratatui-image`, using kitty graphics, iTerm2 images or Sixel, whichever the outer terminal supports. Terminals with none of these get a half-block preview, and "open in system viewer" is offered.
  - **Web**: a lightbox with zoom and pan.
- **Task gallery**: an **Images** section in the task detail lists every attachment of the task, filterable by source and agent.
- **Code review**: changed image files show before and after side by side (or swipe on the web) instead of "binary file changed".
- **Images in terminals** (kitty graphics):
  - Banai takes the placements libghostty-vt reports for each frame, decodes the image data (PNG and raw RGB/RGBA, as herdr-app does), caches it by image ID, and draws it at the placement's cells. In the TUI it is drawn with `ratatui-image`; on the web, as an image layer over the ghostty-web canvas.
  - Unicode-placeholder placements are supported.
  - Images are clipped to the pane. The cache per terminal is capped (default 64 MiB).
  - Any image in a pane can be opened in the viewer or saved as an attachment.
- **Sixel from programs** is not shown, because libghostty-vt does not parse it. Coding agents use kitty graphics or none. Revisit if Ghostty adds Sixel.

### Pasting images
- **Anywhere text can be typed**:
  - the new-task request box (the rewrite agent sees the images, e.g. mockups and bug screenshots, and keeps them in the brief);
  - task edit, messages to agents, Needs You answers, Request changes, and code review comments.
- How to paste:
  - **TUI**: `alt-v` (configurable). Terminals only pass text on paste, so Banai reads the image itself from the OS clipboard with `arboard` (Linux X11 and Wayland, macOS, Windows).
  - **Web**: the normal paste (`ctrl-v` / `cmd-v`) or drag and drop.
- The image is validated, saved as an attachment, and inserted as `![](attachment:ID)` at the cursor. It shows as a chip or thumbnail and can be captioned or removed before sending.
- **When text with images goes to an agent**, Banai:
  1. uploads each image to the agent's machine with herdr-core `terminal.put_begin/put_chunk/put_finish`, into the agent's worktree under `.banai/attachments/` (added to `.git/info/exclude`, so it is never committed);
  2. replaces the reference with the file path in the runner's format (`image_paste = "path"`, or a custom form such as `"@{path}"`; `"none"` sends the caption only).

  This works for local, Docker and remote agents alike.
- **Pasting straight into an agent's terminal**:
  - `alt-v` in a focused terminal does the same upload and types the path as a bracketed paste.
  - Plain `ctrl-v` still goes to the program, so Claude Code's own clipboard paste keeps working when the agent runs on the person's machine.
  - Text paste is unchanged.
- **TUI over SSH**: `arboard` reads the clipboard of the machine Banai runs on, not the person's. Use the web app in that case, or paste a file path.

## TUI

Tabs (number keys switch):

1. **Tasks**: the Kanban board (Backlog, Ready, In progress, Review, Done) and a list view (switch with `v`). Cards show progress, crew states, Needs You count, review round. Filters by project, scope, status, label, role.
2. **Inbox**: items from agents, with its own tabs (see below). Unread count shows in the tab title.
3. **Agents**: grouped by task; under each task, its agents (saved name, role, scope, state, working time, tokens, cost), then a separate **Shells** section. Attach, split view, stop, resume, open shell.
4. **Monitor**: every agent at once, live (see Monitor).
5. **Roles**: every role with avatar, display name, color, and counts of its agents by state. Create and edit a role (name, avatar PNG or icon picker, color picker, instructions, defaults). Opening a role shows **all agents of that role** across projects and tasks:
   - columns: agent name, task, project, scope, runner icon, model, state, started, last activity, working time, tokens, cost;
   - filter by state (`waiting-handoff`, `working`, `needs-you`, `idle`, `done`, `failed`, `stopped`), project, task, runner;
   - sort by last activity (default), started, working time, tokens, cost, name;
   - `enter` opens the agent detail, `a` attaches.
6. **Templates**: team and review/success/failure templates; create, edit, copy; built-ins marked.
7. **Projects**: projects, type, repositories or services, and project settings (teams, review mode and templates, Done action, evidence, review tools).
8. **Activity**: the event log, filterable by project, task, agent, kind.
9. **Config**: settings, runners, keys, theme, token limit, web and security settings.

Task detail view: completion report (when present), brief, criteria checklist, scopes, progress and activity log, **Agents** section, Needs You items, shells, subtasks, message thread, decisions, evidence, review history, **Changes** (code review), events, cost.

**Agents section of a task**: every agent ever created for the task, one row (TUI) or card (web) each:
- role avatar, display name and role key, in the role color;
- runner icon and name, and the model;
- saved agent name, scope, state, progress step, working time, tokens;
- actions: attach, preview, message, stop, resume.
Grouped by state (needs you, working, waiting for handoff, idle, done/stopped), with the handoff order shown in Handoff mode. Task shells are listed under it in their own section.

Agent detail view: header with role avatar, display name, runner icon and saved name; then its instructions and context as sent, state timeline, messages in and out, handoffs, reports, evidence, worktree diff, tokens and time.

### Code review view
- Built in (TUI and web) for the task branch against its base, per scope, or for one agent's worktree.
- File tree with change counts, unified and side-by-side diff, syntax highlighting, jump between hunks, filter by agent or scope.
- Line comments collected into one **Request changes** message, sent to chosen agents (or the failure template).
- **External review tools**: configured as argument lists with placeholders `{worktree}`, `{repo}`, `{base}`, `{branch}`, e.g.

  ```toml
  [review_tools.tuicr]
  command = ["tuicr"]
  cwd = "{worktree}"
  ```

  Opened from the Changes view; runs as a task shell in herdr-core, so it is drawn inside Banai (and in the browser) like any terminal. Output a tool writes to a file can be attached to the Request changes message.

**Native feel** (TUI and web):
- **Command palette** (`ctrl-k`): every action by name, with its key shown.
- **Fuzzy jump** (`/`): any task, agent, role, project or attachment.
- **Key hints**: after a prefix key (`ctrl-q`, `g`), the possible next keys are shown.
- **Colours**: by default Banai uses the terminal's own 16-colour palette, so it matches the person's terminal theme; full themes are optional.
- **Instant start**: the board opens straight from SQLite; herdr-core connects in the background and live state fills in.

**Clean up** (never automatic): from a Done or Cancelled task's menu, or key `X` (configurable), Banai lists the worktrees and branches it would remove (task branches, `per-agent` branches) and asks to confirm. Worktrees with uncommitted changes are skipped unless forced. The Projects tab has "Clean up all Done/Cancelled tasks" with the same confirmation. Agent records, transcripts and attachments are kept.

Keyboard first, mouse supported. Every action reachable from the TUI is also in the web app and the CLI.

## Inbox

- Agents send items with `banai agent notify --kind <kind> --title ... --body ...`.
- Banai sends its own items:
  - `completed` with the completion summary;
  - `review-failed` with feedback;
  - agent failed, evidence failed, agent idle too long, review round limit reached, token limit reached;
  - `permission` when a runner reports `blocked`.
- **Inbox tabs** group related items:
  - **Needs You**: `permission`, `question`, `blocked`. Also shown as a counter on every screen and on task cards.
  - **Completed**: `completed` items with their summary; `enter` opens the task detail.
  - **By task**: items grouped by task, one thread per task.
  - **Failures**: agent crashes, failing evidence, failed reviews.
  - **All**.
- Actions: open the linked task or agent, answer a question (the answer goes back to the agent as a message), open the terminal for a permission item, mark done, snooze, mute a task.
- Optional desktop notification for `Needs you` items (config flag).

## Monitor

A **Monitor** tab in the TUI and a Monitor page on the web: every agent of every project on one screen, live.

- **Summary row**: agents running, needs you, working, idle, failed; tokens and cost today against the limit; working time today.
- **Agent table** (one row per agent, sortable and filterable by project, task, role, runner, state):
  name, project, task, role, runner/model, state (needs you / working / done / idle / stopped / failed), state since, working time (today and total), tokens (input, output, cache), cost, tokens per minute, context used %, last message or report.
- **Live screens**: a grid of agents' screens (observe-only viewers), click or `enter` to attach.
- **Alerts** (also sent to the Inbox): working with no output for N minutes (default 15), idle after a hand-off for N minutes, error status, token rate spike, limit at 80% and 100%.
- **Agent timeline** (drill-down): state intervals, turns, messages, reports, evidence runs and each model response with its tokens, on one time axis.
- **Charts** (web): tokens and cost over time per agent, task, project, runner; working time per day.
- Full transcript per agent and shell, searchable. Event log (append-only) for every change, exportable as JSON lines. "Needs you" counter visible everywhere.

## Working time and tokens

Both are recorded from facts as they happen and stored at full precision (integer token counts, millisecond UTC timestamps). Nothing is estimated from screen text; anything not known is shown as `unknown`, never as zero.

### Working time
- Every agent state change is stored as an interval: agent, state, start ms, end ms, source (`osc7501`, `banai-report`, `core-event`). Start and end come from herdr-core's `status_ms` when present, else the time Banai received the event.
- Totals per agent, task, role, project and day: **working** (`working`), **waiting for you** (`blocked`), **idle**, and **wall time** (start to stop).
- `banai watch` records intervals while the TUI and web are closed. After a reconnect or a `missed` event it reconciles from the core snapshot. A gap when nothing was watching is stored as `unknown`, not counted as working.
- A runner that reports no status has working time `unknown` (wall time is still exact). Banai installs status hooks where the runner allows (spike item).

### Tokens
- Read from each runner's own usage records, as today's Banai does for Claude Code (`usage = "claude-transcript"`, reading `usage` from its transcript JSONL). Each runner config names its reader; Codex and others get readers where their logs carry usage.
- One row per model response, keyed by the runner's message/request ID, so reading twice never counts twice.
- Each row: agent, task, model, time, input, output, cache write (5 min), cache write (1 h), cache read.
- Cost is computed with the pricing table at import time and stored with the row, so a later price change does not rewrite history (a "reprice" action exists).
- `banai watch` follows transcripts live; the Monitor updates within a few seconds of each response.
- Runners with no reader show tokens `unknown`; the token limit warns that it cannot count them.
- Totals per agent, task, role, project, runner, model and day; export as CSV and JSON.

### Token limit
- One overall limit (`limits.tokens`, default none). herdr-core has no pause, so when the limit is reached `banai watch`:
  - interrupts each working agent's current turn (`terminal.interrupt`);
  - holds queued messages and handoffs, and refuses new agent starts;
  - sends a `blocked` Inbox item.
- Raising the limit releases the held messages and sends each interrupted agent "continue".

## Web app

- `banai serve` starts the web server (default `127.0.0.1:7420`). Same views as the TUI: Tasks (board/list), Inbox, Agents, Monitor, Roles, Templates, Projects, Activity, Config, task and agent detail, code review, image viewer.
- Live updates over one WebSocket (task, agent, Inbox, usage events).
- **Terminals in the browser**: attach, split view, preview, task shells. The server relays herdr-core attach streams over WebSocket; the browser draws them with ghostty-web. Keys follow the same rule as the TUI (everything to the program except Banai's reserved keys).
- TUI, CLI and web can be used at the same time on the same data (SQLite in WAL mode; all writes go through `banai-core` services).
- Same command palette (`ctrl-k`) and fuzzy jump (`/`) as the TUI.
- Responsive layout for a laptop; phone gets Inbox, Monitor and approve/reject (no terminal typing on phones in v2).

## Docker install

- One image, `banai`, with: the `banai` binary, herdr-core (pinned version, checksum checked at build), git, and optional runners chosen by build argument (e.g. Claude Code). Multi-stage build (Rust + Zig, Node for the web app).
- `compose.yaml`:
  - starts herdr-core, `banai watch` and `banai serve` inside the container;
  - publishes the web port on `127.0.0.1:7420` only;
  - volumes: `/data` (SQLite, config, transcripts), `/repos` (project repositories, bind-mounted), runner credentials (named volume);
  - secrets (API keys) from an env file or Docker secrets, never baked into the image.
- TUI inside Docker: `docker compose exec banai banai`.
- Health check: `banai doctor` (core reachable, database writable, web up).
- The image is a Linux image (x86_64 and aarch64). It runs on Linux, and on macOS and Windows through Docker Desktop (or another Linux VM engine). No Windows containers.
- On macOS and Windows, bind-mounted repos are slower than native; the docs recommend keeping repos in a Docker volume or running natively for large repos.
- Upgrades: pull the new image; data stays in volumes; database migrations run on start, with a backup first.

## Security

Banai can start programs and type into terminals, so web access equals shell access on that machine. It is locked down by default.

1. **Network**
   - The web server listens on `127.0.0.1` only by default.
   - Listening on any other address is refused unless TLS is set (certificate files) or `--behind-proxy` names the trusted proxy.
   - The herdr-core socket is never exposed; only the Banai server talks to it.
2. **Login**
   - One owner account. On first `banai serve`, a one-time setup link (random token, 15 minutes) is printed to the console to set the password.
   - Passwords hashed with Argon2id. Login rate-limited with lockout after repeated failures.
   - Sessions: random IDs in `HttpOnly`, `Secure`, `SameSite=Strict` cookies; idle and absolute expiry; "log out everywhere".
   - API tokens for scripts and remote CLI, read-only or read-write, stored hashed, revocable.
   - Typing into a terminal from the web needs a login newer than `security.terminal_reauth` (default 12 h).
3. **Web hardening**
   - Every write and every WebSocket upgrade checks `Origin`/`Host`.
   - Strict Content-Security-Policy with no inline scripts, plus standard security headers.
   - Request size limits. Markdown rendered without raw HTML.
   - **Attachments**:
     - type checked by decoding, size-limited, re-encoded to drop metadata;
     - served only to a logged-in person, with `Content-Type` from the decoded format and `nosniff`;
     - copies for agents go only into that task's worktrees, excluded from git;
     - an agent can attach images only to its own task and read only its own task's attachments.
   - **Image uploads** (role avatars, runner icons): PNG only, at most 1 MiB and 1024x1024. Decoded and re-encoded (drops metadata and anything hidden in the file) and stored in Banai's data folder under a random file name. Served with `Content-Type: image/png` and `X-Content-Type-Options: nosniff`. SVG is accepted only for built-in icons shipped with Banai.
4. **Agents cannot act as the person**
   - Each agent gets its own token (`BANAI_AGENT_TOKEN`), bound to its saved name and task.
   - Only the `banai agent` prefix is pre-approved in the runner; every other command keeps the runner's own permission prompts, and the person's global runner settings are never changed.
   - Agent commands are checked against the agent's role permissions.
   - Agents can never approve, move a task to Done, change the crew, change project settings (review mode included) or limits, or read other tasks.
   - Automated review moves a task only as the project's review mode allows: Banai applies the verdict, not the agent.
   - Only agents started from the task's review template can send a verdict.
   - These checks live in `banai-core`, so CLI, TUI and web all enforce them.
5. **Secrets**
   - Runner API keys come from the environment or files. They are never stored in SQLite and never sent to the browser.
   - Known secret patterns are redacted from transcripts, logs and Inbox items before they are stored or shown.
6. **Files and commands**
   - Worktrees only under the project's repository paths, with path checks against `..` and symlink escapes.
   - Evidence commands come from the task and run in the agent's worktree through herdr-core `exec` (no shell line unless the command is one).
   - The web can open a shell only as an explicit task shell.
7. **Docker**
   - Runs as a non-root user, with `no-new-privileges`, `cap_drop: ALL`, and a read-only root filesystem except the volumes.
   - Never mounts the Docker socket.
8. **Supply chain**
   - Lockfiles committed; `cargo deny`, `cargo audit` and `npm audit` in CI.
   - herdr-core release pinned and checksum-verified.
9. **Project config trust**
   - Commands from a repository's `.banai/` never run before the person approves them, and are asked about again after any change.
10. **Audit**
   - Logins, failed logins, token creation and use, approvals and security setting changes go to the event log.

## CLI

Same model as the TUI. Sketch:

```text
banai project add|list|edit|rm
banai project service add|list|edit|rm <project>      # microservices
banai project set <project> review=auto|review-only|off review_template=T success_template=T failure_template=T done=none|merge-locally
banai project teams <project> --add|--rm <team>
banai role add|edit <key> [--name "Maya"] [--image avatar.png | --icon code] [--color "#22c55e"]
banai role list | show <key> | rm | copy
banai role agents <key> [--state working,needs-you] [--project P] [--sort last-activity|started|time|tokens|cost|name] [--json]
banai runner add|edit|list|show|rm <key> [--name ..] [--icon file.png] [--glyph ..] [--color ..]
banai template team|review add|list|show|edit|rm|copy
banai task new|list|show|edit|move [--scope be,fe|auth,billing]
banai crew show|add|rm|edit|mode <task>               # the task's crew
banai crew branches <task> shared-aware|shared|per-agent
banai task start <task> [--team T] [--add be:developer@claude:opus] [--rm tester] [--mode handoff]
banai task changes <task> [--agent N] [--tool tuicr]  # code review
banai task cleanup <task> | --done|--cancelled [--project P] [--force]   # remove worktrees and agent branches
banai backup [--to FILE]                              # database + data folder snapshot
banai export [--project P] --to FILE | import FILE    # versioned JSON + attachments
banai config show [--layers] | trust [--project P] | check
banai hooks list | test <event>
banai events --follow [--json] [--type task.*]
banai runner check <key>
banai update [--channel stable|beta]
banai logs [--follow] [--debug]
banai doctor [--report]                               # --report: redacted bug-report bundle
banai agent list [--task T]|attach|resume|stop <name>
banai shell open|list|attach|close <task|name>
banai watch [--status|--stop]                # background jobs, runs in herdr-core
banai serve [--bind ADDR] [--tls-cert F --tls-key F] [--behind-proxy IP]
banai auth setup|passwd|logout-all
banai token add --read|--write NAME | list | rm NAME
banai monitor [--json]                      # the Monitor table, once or --watch
banai usage [--task T] [--agent N] [--project P] [--since D] [--csv|--json]
banai inbox list|show|answer|done|snooze
banai review approve|request-changes <task> [--to N] [-m "..."]
banai log [--task T] [--agent NAME] [--json]
banai image add <task> <file|--clipboard> [--caption ..] | list <task> | show <id> | save <id> <file> | copy <id>

# used by agents inside their session (their own name comes from BANAI_AGENT)
banai agent brief [--full]            # my context (full only if allowed)
banai agent progress <0-100> "current step" | log | decide | criterion | evidence
banai agent submit --summary ... --config ... --notes ... --manual ... --release ...
banai agent verdict pass|fail --feedback "..."        # review agents only
banai agent attach <file> [--caption ..]              # add an image to my task
banai agent send --to <name|{{role}}|{{next}}> --kind <kind> "..."
banai agent inbox            # read messages addressed to me
banai agent notify --kind <kind> --title "..." --body "..."
banai agent draft --file task.json                    # writer role only: the structured task
```

Exit codes and `--json` output on every read command, so scripts and agents can parse them. Any command accepts `--server URL` (or `BANAI_SERVER`) to work against a remote `banai serve` through API v1.

## Keep from current Banai

- Plain-words task writing with rewrite templates.
- Project type and `be`/`fe` agent sides (types are now `standalone`, `fullstack`, `microservices`).
- Git worktrees and a branch per task (now with a branch strategy per task, see Git branches and worktrees).
- Evidence run by Banai; failing evidence blocks submit; review needs all criteria met.
- Runners config (claude, codex, opencode, pi, omp, gemini, aider, custom) and model lists.
- Starting prompt templates (feature, refactor, review, tests-first), now as built-in role and team instructions.
- Themes, key config, date/time config, pricing.
- Never push.

## Remove

- tmux: install step, session naming, `tmux attach`, backdrop, every tmux call.
- The herdr CLI multiplexer option from T-39 (herdr TUI panes and its CLI).
- Banai's own ANSI re-rendering of agent output for attach/watch (`tui/ansi.rs`, `tui/live.rs` style capture). herdr-core renders panes.
- The old computed session name `<role>-<branch>-<be|fe>`. Names are now scope-first and saved.

## Speed budgets

Checked by benchmarks in CI; a regression fails the build.

| What | Budget |
|---|---|
| TUI cold start to board drawn | < 150 ms (board from SQLite; herdr-core connects in the background) |
| Keypress to new frame | < 16 ms |
| Board, list and fuzzy jump with 5,000 tasks | stays under the frame budget |
| Attached terminal | no visible lag compared with herdr-app on the same machine |
| Web first load (local) | < 1 s; JavaScript bundle < 300 KB gzipped |

## Development

- **`justfile`**: `just dev`, `just test`, `just web`, `just bench`, `just docs`.
- **`just dev`** starts an isolated herdr-core, the fake runner, a seeded demo project (tasks in every column, agents in every state) and the web app with hot reload. A new contributor sees a working board in one command.
- **Pinned tools**: a Nix flake and a devcontainer pin Rust, Zig and Node versions.
- **Docs**: `ARCHITECTURE.md`, `CONTRIBUTING.md`, `GLOSSARY.md` and ADRs in `docs/adr/`.
- **Logs**:
  - structured logs (`tracing`) written to a log file in the data folder;
  - `banai logs [--follow]` reads them, and `--debug` raises the level;
  - `banai doctor --report` writes a bug-report bundle with secrets redacted;
  - OpenTelemetry export comes later.
- **Updates**:
  - `banai update` installs signed releases (like `hc update`), with `stable` and `beta` channels;
  - a quiet "new version" note in the status bar;
  - Docker users pull the image instead.

## Testing

- Tests never touch the person's real herdr-core: they start their own core with its own state folder and socket (herdr-app's rule: an isolated core per test run) and stop it afterwards.
- A **fake runner** (small test binary) plays an agent: prints output, reports OSC 7501 status, writes a usage transcript, calls Banai agent commands. CI uses it instead of real AI runners, so tests are free and repeatable.
- Real-runner checks (Claude Code, Codex) are a manual smoke test before each release.
- Web: API tests in Rust, UI tests with Playwright against `banai serve` on the fake runner.

## Risks

| Risk | Checked in | Fallback |
|---|---|---|
| ghostty-web is not ready or its API differs | spike | xterm.js in the browser (TUI keeps libghostty-vt) |
| `ghostty-sys` (Zig) does not build on Windows or macOS Intel | spike (build-only job) | ship those targets later; Linux and Apple Silicon first |
| A runner cannot pre-approve `banai agent` commands | spike, `banai runner check` | `preapprove = "none"`: the person sees prompts, and Banai warns at agent start |
| A runner does not report OSC 7501 status | spike | hooks where the runner has them (Claude Code hooks); else Banai reports + core events only, working time `unknown` |
| `arboard` cannot read images on some Wayland setups | spike | `wl-paste` when present; else paste a file path or use the web |
| herdr-core API is a preview and changes | every core update | `hello` compatibility check, `USES` list, pinned minimum version; API only grows by its own rule |
| Shared-branch agents step on each other | collaboration milestone | `per-agent` strategy per task |

## Milestones

Estimates are for one developer working full time with coding agents. Each phase ends in a usable release.

### Phase v2.0: TUI + CLI on Linux and macOS (about 10-13 weeks)

0. **Spike (3-4 days).** A minimal Rust client built like herdr-app: find the core (`core_bin.rs` rules), `hc connect` framed connection with the `hello` check, run `claude` with name, labels and keep; subscribe to events; build `ghostty-sys` with Zig and draw the terminal through libghostty-vt into ratatui; type into it; show two panes (one `observe`); quit and re-attach; write `herdr.seen`. Show a `kitten icat` image in a pane; paste a clipboard image into Claude Code through `terminal.put_*`; check OSC 7501 status from Claude Code and Codex; confirm `banai agent ...` runs without a prompt in Claude Code, Codex, opencode and Gemini. Build-only check of `ghostty-sys` on Windows. Relay one attach stream over WebSocket to a page drawing it with ghostty-web. Write findings in `docs/plans/herdr-core-spike.md` and update Risks.
1. **Core data (1.5-2 weeks).** Workspace layout, dev kit (`justfile`, `just dev`, Nix flake, devcontainer), CI on Linux and macOS with benchmarks, isolated test core and fake runner, structured logs. Config layers, project config and trusted commands. API v1 types and schema check. Actor and machine fields. SQLite schema and services for project (type, services, settings), roles (identity, instructions), runners (identity, built-in icons), team and review templates, task (scopes, brief parts, completion report, review history), crew, branch strategy, agent (saved name), shell, message queue, inbox item, event, state intervals, usage rows, attachments. Name generation, placeholder resolution and scoped context building, with tests for the type-change case. Permission checks (person vs agent vs review agent). Runner capabilities and `banai runner check`. CLI for all of them. Built-in templates.
2. **Agent runtime (1.5-2 weeks).** herdr-core client (connect, setup checks, events), start, attach, detach, resume, stop, task shells, split view, kitty graphics in panes, image paste, branches and worktrees per strategy, evidence through `exec`, message queue and interrupt; hooks, before-hooks and the event stream; `banai watch` with intervals, usage import, token limit and transcripts.
3. **TUI (2 weeks).** Kanban board, task detail with Agents section, agent detail, Agents, Monitor, Roles (with role agent list), Templates, Projects, Config tabs; crew dialog with branch strategy; avatars and runner icons; image viewer; clean up; command palette, fuzzy jump, key hints, terminal-palette colours; instant start.
4. **Collaboration (1 week).** Writer role, collaborate-all and handoff modes, `on-handoff` agents, scoped starting prompts, `shared-aware` branch note, lead subtasks, completion report.
5. **Review (1-1.5 weeks).** Review modes, review/success/failure templates, verdicts, round limit; code review view (with image diffs); external review tools.
6. **Inbox and Activity (0.5-1 week).** Needs You (permission opens terminal), Completed and other Inbox tabs and actions, event log view, alerts, notifications, `banai backup`, `banai export`/`import`, `banai update`, `banai doctor --report`. Then docs and a security review of v2.0.

### Phase v2.1: Web and Docker (about 3-4 weeks)

7. **Web (2-3 weeks).** `banai serve` serving API v1, remote CLI (`--server`), login and tokens, all views, browser terminals, image paste and viewer, live updates, security headers and checks, Playwright tests.
8. **Docker (3-4 days).** Image, `compose.yaml`, volumes, health check, upgrade path, hardening.

### Phase v2.2: Windows (about 1-1.5 weeks)

9. **Windows.** Windows CI, fixes it finds (paths, shells, ConPTY input, ACLs, notifications), `install.ps1`, release artifacts.

### After each phase
10. **Polish (about 1 week per phase).** Security review, docs, screenshots, release.

Total: about 16-21 weeks, polish included.

## Acceptance criteria

- `tmux` and the `herdr` CLI are not called anywhere; `grep -ri tmux src` returns nothing. All terminal work goes through the herdr-core API.
- Banai finds herdr-core with herdr-app's search rules, and shows a setup screen (install, update core, update Banai) when none usable is found.
- Agent terminals in Banai draw through libghostty-vt: an agent looks the same in Banai as in herdr-app (colors, cursor, mouse, wide characters).
- While a terminal has focus, every key except Banai's reserved keys reaches the program; plain `ctrl`+letter always does.
- Looking at an agent in Banai marks it seen in herdr-app too (`herdr.seen` label), and the other way round.
- A dropped core connection reconnects and reattaches without marking agents dead.
- The rewrite agent turns a plain-words request into a task with shared, per-scope and per-role brief parts; it stays in Backlog until the person moves it to Ready.
- `standalone` projects show no stack options; `fullstack` tasks have the scopes `fe`, `be` or both; `microservices` tasks have one or more services as scopes. Agents get the repository and context only for their scope.
- A person can create projects, roles, team templates, review templates and tasks from the TUI, the web app and the CLI; built-in templates exist for each kind.
- Picking a team template fills the crew; the person can add, edit and remove agents before and after start, and the template stays unchanged.
- In handoff mode, `on-handoff` agents do not start until a handoff arrives, and agents can only message their next/previous step (and the person). In collaborate-all mode every agent can message every other.
- An agent with `scoped` context receives only the shared brief, its scope's part and its role's notes (test checks the prompt).
- Agent names follow `[<scope>-]<role>-<branch>[-<n>]`: no scope in `standalone`, `be`/`fe` in `fullstack`, service key in `microservices`; no number unless the name is taken.
- Agent names are saved on creation and never recomputed. After a project changes from `standalone` to `fullstack`, old agents attach and resume under their old names, and new agents get `be-`/`fe-` names that are saved too.
- Submit is refused without all five completion report sections; the completed Inbox item shows the summary and opens the task detail.
- Permission prompts, questions and blockers appear in Needs You; answering one reaches the agent.
- Review modes behave as the table in Task flow says: `auto` pass -> Done, `review-only` pass -> stays in Review, fail -> In progress with feedback in both; success/failure templates run on the result; after the round limit the task waits for the person.
- The code review view shows the task's changes per repository/service and per agent; line comments become one Request changes message. A configured external tool (`tuicr`) opens as a task shell in the task's worktree.
- No two saved agents or shells share a name.
- Task shells (`[<scope>-]shell-<branch>[-<n>]`) are listed apart from agents and never receive agent messages.
- Placeholders resolve to the crew's saved names in each starting prompt.
- Agents and shells keep running after the TUI exits (they live in herdr-core); reopening the TUI finds them by label and re-attaches.
- Saved names are at most 32 characters and are the herdr-core terminal names.
- With `limits.tokens` set, reaching it pauses agents and sends an Inbox item; with no limit set, nothing is paused.
- Attach, detach, resume and split view work inside the Banai window; no other window or multiplexer UI opens.
- Agents can message each other and the person; messages show in the task thread and the Inbox.
- Inbox shows grouped tabs, unread counts, and answering an item delivers the answer to the agent.
- Every task change, crew change, message, decision, evidence run and agent lifecycle change appears in the Activity log.
- A task reaches Review only with all criteria met and passing evidence. It reaches Done only by the person's approval or by a passing review in `auto` mode.
- The web app shows the same tasks, agents, Inbox and Monitor as the TUI, live, while both are open; an agent can be attached and typed into from the browser.
- `docker compose up` on a clean machine gives a working Banai at `http://127.0.0.1:7420`; `docker compose exec banai banai` opens the TUI on the same data; data survives an image upgrade.
- Without TLS or `--behind-proxy`, `banai serve` refuses to listen on anything but localhost.
- Every web page, API call and WebSocket needs a login or API token; a request with a foreign `Origin` is refused.
- An agent token cannot approve, move a task to Done, change the crew, project settings or limits, or read another task; only review-template agents can send a verdict (tests cover each).
- No API key appears in SQLite, the browser, transcripts or logs (test with a planted fake key).
- The Monitor lists every agent with state, working time, tokens and cost, updating within 5 seconds.
- A role can be given a display name, a PNG avatar or a built-in icon, and a color. Every view that shows an agent shows its role avatar (image on the web and in image-capable terminals, colored glyph otherwise), display name and runner icon.
- The role view lists every agent of that role across projects, filters by state, project, task and runner, and sorts by last activity, start, working time, tokens, cost and name.
- The task's Agents section shows each agent's role avatar, display name, role key, runner icon, model, saved name and state.
- Built-in runners (`claude`, `codex`, `opencode`, `pi`, `omp`, `gemini`, `aider`) have icons; a runner added in config with its own PNG icon shows it everywhere.
- A non-PNG, oversized or malformed avatar upload is rejected; accepted PNGs are re-encoded before storing.
- An image a program draws with kitty graphics (e.g. `kitten icat` in a task shell) shows in the TUI pane (kitty, iTerm2 or Sixel outer terminal; half-blocks otherwise) and in the browser.
- Pasting a clipboard image works in every text box (TUI `alt-v`; web paste or drop): it is stored as an attachment and shown as a thumbnail or chip.
- Sending text with an image to an agent puts the file in the agent's worktree under `.banai/attachments/` and gives the agent its path; Claude Code reads it, including when the agent runs in Docker and the person uses the browser. The file never shows in `git status`.
- Every image (pasted, agent-attached, captured from a terminal, or changed in the diff) opens in Banai's viewer, in the TUI (kitty, iTerm2 or Sixel terminals; half-block preview plus "open in system viewer" otherwise) and on the web; the task's Images section lists them all.
- A file renamed to `.png` that is not an image is rejected; EXIF data is gone after upload.
- Importing the same runner usage twice gives the same totals; a fixture transcript with known responses gives exact token counts.
- Working time equals the sum of `working` intervals; time with nothing watching shows as `unknown`.
- The same task flow works natively on Linux (x86_64, aarch64), macOS (Apple Silicon, Intel) and Windows 10/11 x86_64:
  - install;
  - find or install herdr-core;
  - create a project and task;
  - start a crew, attach, type, detach, resume;
  - open a task shell;
  - use the web app;
  - read usage.
- Data and config live in each OS's standard folders and are readable only by the owner.
- Branch strategies work as the table in Git branches and worktrees says:
  - `shared-aware` puts every code-editing agent of a scope in one branch and worktree, and its first prompt names the others;
  - `shared` does the same without the note;
  - `per-agent` gives each agent its own branch, merged into the task branch on handoff and submit, with conflicts becoming Needs You items.
- A message to a working agent waits until it is idle, unless the person chose "interrupt now".
- A permission item in Needs You opens the agent's terminal.
- Reaching the token limit interrupts working agents and holds messages; raising it resumes them.
- Nothing is cleaned up automatically. Clean up (menu, `X`, or `banai task cleanup`) removes only the listed worktrees and branches after confirmation, and skips uncommitted work unless forced.
- Tests run against an isolated herdr-core and the fake runner; the person's real core is never touched.
- `cargo test`, `cargo clippy -- -D warnings`, `cargo deny check` and the web app's tests pass in CI on the platforms of the shipped phase (Linux and macOS from v2.0, Windows from v2.2).

- A `.banai/` folder in a project's repository overrides global and built-in roles, templates and settings; a same-named role file replaces the global one whole.
- A hook or evidence command from a cloned repository's `.banai/` does not run until the person approves it, and asks again after it changes.
- An after-hook receives the event JSON and cannot slow Banai down; a before-hook that exits non-zero, crashes or times out stops the move, start, submit or merge and creates a Needs You item.
- CI fails when a change breaks API v1's committed schema.
- `banai events --follow --json` prints every event live.
- `banai export` then `banai import` on a fresh install gives the same projects, tasks, agents, events, usage and attachments.
- Every record and event has an actor; agents, shells and repository paths have a machine (`local`).
- The speed budgets pass in CI benchmarks.
- `ctrl-k` runs any action; `/` jumps to any task, agent, role or project; Banai's default colours follow the terminal's palette.
- `just dev` on a fresh clone (with Nix or the devcontainer) shows a working board with fake agents.
- `banai runner check claude` reports which capabilities work.
- A Claude Code agent runs `banai agent progress`, `send` and `submit` without any permission prompt; any other command (e.g. `rm`) still prompts; `~/.claude/settings.json` is unchanged and `git status` in the worktree is clean.
- `banai doctor --report` writes a bundle containing no API keys (test with a planted fake key).

Each criterion applies from the phase that ships its feature.

## Decisions

1. **Session lifetime**: herdr-core keeps terminals alive (as for herdr-app), so Banai has no session daemon. Background jobs run as `banai watch` inside a kept herdr-core terminal.
2. **herdr-core is used the way herdr-app uses it**: a required separate program reached through `hc connect`, terminals drawn by Banai with libghostty-vt (ghostty-web in the browser), shared `herdr.*` labels. It cannot be linked as a crate (binary only, unpublished).
3. **Old data**: fresh start, no import.
4. **Teams are templates**: global, offered per project (multiple), copied into a per-task crew that the person can change freely.
5. **Collaboration**: two modes, Collaborate all and Handoff; agents can wait for a handoff; agents get scoped context by default.
6. **Agent names**: scope-first, short, saved on creation, never recomputed; scope prefix (`be`/`fe` or service key) only in `fullstack` and `microservices` projects; number only on a clash.
7. **Limits**: one overall token limit, default no limit.
8. **Web and Docker**: `banai serve` gives the full app in the browser, secure by default (localhost only, owner login, TLS required for remote). Docker image runs Banai, herdr-core and agents together.
9. **Tracking**: working time from recorded state intervals, tokens from runners' own usage records per response; unknown is shown as unknown.
10. **Platforms**: native Linux and macOS in v2.0, Windows (x86_64) in v2.2; aarch64 on Linux and macOS; same targets as herdr-core; core reached only through `hc connect`; Docker is a Linux image usable on all three; WSL-hosted agents later.
11. **Project types**: `standalone`, `fullstack`, `microservices` (replaces the old `backend`/`frontend` types; a single-repo backend or frontend is `standalone`).
12. **Review**: per-project mode `off`, `auto` (default), `review-only`, with review, success and failure templates and a round limit (default 3). Automated Done never pushes.
13. **Roles look like people**: each role has a display name, a PNG avatar or built-in icon, and a color, shown wherever its agents appear. Runners have icons too, built-in and appendable in config. The TUI shows images only where the terminal supports them, otherwise a colored glyph.
14. **Images**: every image is an attachment that opens in Banai's viewer (TUI and web); clipboard images can be pasted into any text box and into agent terminals; for agents, images are uploaded through herdr-core into the worktree and given as paths. Kitty graphics from programs are drawn; Sixel from programs is not (Ghostty does not parse it).
15. **Branches**: a branch and worktree per stack or service, with a per-task strategy: `shared-aware` (default; agents told who shares it), `shared`, or `per-agent` (merged by Banai).
16. **Busy agents and limits**: messages wait until the agent is idle unless the person interrupts; permission items open the terminal; the token limit interrupts and holds instead of pausing.
17. **Phases**: v2.0 TUI + CLI on Linux and macOS, v2.1 web and Docker, v2.2 Windows.
18. **Clean up is manual**: menu, key `X` or CLI, with confirmation; no automatic cleanup in v2.
19. **Testing**: isolated herdr-core and a fake runner in CI; real runners in a manual release smoke test.
20. **Vocabulary**: one word, **Scope**, for what a task changes and what an agent works on; canonical terms in `GLOSSARY.md`.
21. **Configuration**: built-in < global < project config (`.banai/` in the repository), files replaced by name, `project.toml` merged by key, every file versioned; repository commands need the person's trust (ADR 0003).
22. **Agents use the CLI**, not MCP (ADR 0002).
23. **API v1**: one versioned HTTP + JSON API with a generated schema checked in CI; local CLI and TUI call the core directly, `--server` uses the API.
24. **Hooks**: after-hooks (async) and before-hooks that can stop moves, starts, submits and merges, failing closed into Needs You; plus `banai events --follow`.
25. **Ready for later**: actor and machine fields now; versioned export/import; herdr-app mod and plugins later.
26. **Speed and feel**: CI-checked budgets; command palette, fuzzy jump, key hints, terminal-palette colours; React for the web.
27. **Developer friendly**: `just dev` with fake agents, Nix flake and devcontainer, structured logs and bug-report bundle, `banai update`, runner capabilities in config.
28. **Pre-approved agent commands**: Banai pre-approves only `banai agent ...` for each agent at start (e.g. Claude Code `--allowedTools "Bash(banai agent:*)"`), never changes the person's global runner settings, and still checks every command against the agent's token.
