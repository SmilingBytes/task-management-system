<div align="center">

# TMS

**A task board for people and AI coding agents, in your terminal.**

Plan the work, hand it to coding agents, watch them run and review the result,
from one keyboard-driven TUI or a scriptable CLI.

[![CI](https://github.com/SmilingBytes/task-management-system/actions/workflows/ci.yml/badge.svg)](https://github.com/SmilingBytes/task-management-system/actions/workflows/ci.yml)
![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

![The TMS board for the plexor project: tasks in every stage, with running, paused and blocked work](docs/screenshots/board.png)

</div>

## 💡 Why TMS

- **One place for the work.** Goal, constraints, acceptance criteria and definition of done live on the task, where people and agents read them.
- **Isolated agents.** Each agent works in its own git worktree of the task branch.
- **Agents report as they go.** Progress, decisions, logs and test evidence arrive through the CLI.
- **People stay in charge.** Only a person approves a task, and TMS never pushes.
- **Local and simple.** One Rust binary and one SQLite file. No server, no account.

## ✨ Features

📋&nbsp; **Tasks:** goal, description, constraints, criteria and definition of done, with duplicates and linked follow-ups.\
🪄&nbsp; **AI task writing:** describe a task in plain words and an agent writes the title and all five sections.\
🗂️&nbsp; **Kanban board:** Backlog → Ready → In progress → Review → Done, plus blocked and archived.\
🤖&nbsp; **Agents:** each claims a task, works in its own git worktree and reports progress and evidence.\
🔍&nbsp; **Review:** criteria, verification and the diff side by side, with optional local merge on approval.\
🧾&nbsp; **Audit trail:** every change by a person or an agent is recorded.\
💰&nbsp; **Cost tracking:** tokens and estimated cost per task, with cached tokens priced separately.\
🖥️&nbsp; **Terminal UI:** keyboard and mouse, Markdown rendering, five themes and rebindable keys.\
⚙️&nbsp; **Configuration:** every setting by category in the TUI, saved checked and with your comments kept.\
🕒&nbsp; **Date and time:** your date format, 12- or 24-hour clock and IANA timezone on every screen.\
🤝&nbsp; **Agent teamwork:** prompts name the other agents on a task, and each agent can get its own extra prompt.\
⌨️&nbsp; **CLI:** every action is scriptable, with `--json` output and stable exit codes.

## 📦 Installation

### Requirements

| Tool | Used for |
|---|---|
| Rust 1.89 or newer | Building TMS. SQLite is bundled. |
| git | Branches and worktrees for agents. |
| [tmux](https://github.com/tmux/tmux) | Where agents run. Installed automatically when missing. |
| [Claude Code](https://docs.anthropic.com/en/docs/claude-code) | The default agent runner, and the default agent for writing tasks. |

The board and the CLI work without tmux and Claude Code; you need them only to start agents and to write tasks with AI.

### Build and install

```sh
git clone https://github.com/SmilingBytes/task-management-system.git
cd task-management-system
cargo install --path .
```

To teach Claude Code agents the TMS workflow (optional):

```sh
cp -r skills/tms ~/.claude/skills/tms
```

## 🚀 Quick start

### In the TUI

1. **Open the board:** run `tms`.
2. **Add a project:** press `5` for Projects, then `n`. Enter the name and the backend and frontend repository paths.
3. **Create a task:** press `1` for the board, then `n`. Describe the task in your own words and press `enter`; the agent writes the details and creates it. (Switch *Rewrite task details* off to fill the fields yourself, then save with `ctrl-s`.) Press `>` to move it to **Ready**.
4. **Start agents:** select the task and press `s`. Pick side, model and prompt per agent, then **Start**.
5. **Watch them work:** press `4` for Agents. Mark agents with `space` and press `A` to attach side by side.
6. **Review:** press `3`, open the task, check the diff with `D`, then press `a` to approve or `r` to request changes.

### On the command line

```sh
# 1. Add a project. --stack is backend, frontend, fullstack or standalone
#    (one repository or monorepo: --path); it is inferred from the paths given.
#    Only fullstack projects let a task pick its stack.
tms project add plexor --backend ~/src/plexor-api --frontend ~/src/plexor-web

# 2. Create a ready task
tms task add "Coupon codes" -p plexor --stack full-stack --ready \
    --goal "Customers can redeem a coupon at checkout" \
    -c "A valid code reduces the total"

# 3. Start agents: one worktree per repository, same branch
tms run T-1 -a dev:be:opus -a ui:fe:sonnet

# 4. Watch them work
tms attach --task T-1

# 5. Approve once the agents submit
tms approve T-1 --merge
```

## 🔄 How it works

```text
 Backlog ──▶ Ready ──▶ In progress ──▶ Review ──▶ Done
                        agents work     a person
                        and report      approves
```

1. A person writes the task (or has an agent write it) and moves it to **Ready**.
2. `tms run` creates the branch and worktrees, then starts each agent with a brief.
3. The agent claims the task (**In progress**) and reports progress, decisions and evidence.
4. The agent submits. The task moves to **Review** only when its evidence passed and every criterion is met.
5. A person approves it (**Done**, optionally merged locally) or requests changes.

## 🪄 Writing tasks with AI

![The new-task form with Rewrite task details on: one free-text field instead of the title and five sections](docs/screenshots/rewrite.png)

The new-task form opens with **Rewrite task details** on. Instead of the title and the five section fields, it shows a single field for the task in your own words.

1. Write the task naturally, or press `ctrl-e` to write it in `$EDITOR`.
2. Press `enter`. TMS runs the configured agent once and creates the task from its answer:
   - a **title** of at most 24 characters, short like a branch name, so it fits a board card;
   - **Goal**, **Description**, **Constraints**, **Definition of Done** and **Acceptance Criteria**, written concisely for a coding agent.
3. If the agent fails or leaves out a section, nothing is created and your text stays in the form with the reason. Repeated key presses while the agent runs never create a second task.

Switch it off for the usual fields. Duplicates and follow-ups open with it off, since their fields are already filled.

The agent, model and prompt are settings (see [Task writing agent](#task-writing-agent)). By default it runs `claude -p --model sonnet`.

## 🖥️ Terminal UI

Run `tms` to open the board.

- **Colour marks state, not decoration:** only the stage dot, progress bar and agent state are coloured.
- **One accent border:** the selected card is the only highlighted one.
- **Cards say what is going on:** running agents, `ready to start`, `paused`, criteria met, or why a task is blocked.

| Task detail | Start agents |
|---|---|
| ![Task detail](docs/screenshots/detail.png) | ![Start agents dialog](docs/screenshots/start.png) |

| Review | Agents |
|---|---|
| ![Review queue](docs/screenshots/review.png) | ![Agents view](docs/screenshots/agents.png) |

| List | Project settings |
|---|---|
| ![Task list](docs/screenshots/list.png) | ![Project settings](docs/screenshots/project.png) |

| Configuration |
|---|
| ![Configuration view, grouped by category](docs/screenshots/config.png) |

### Keys

| Keys | Action |
|---|---|
| `1`–`6` | Board, list, review, agents, projects, configuration |
| `h j k l`, `g g`, `G` | Move |
| `enter`, `esc` | Open, back |
| `n`, `e`, `d d` | New, edit, archive |
| `>`, `<`, `b` | Next stage, previous stage, block |
| `s`, `R`, `W`, `X`, `A` | Start agent, resume conversation, watch conversation (read-only), stop agent (one or all), attach |
| `a`, `r`, `D` | Approve, request changes, diff |
| `/`, `p`, `:`, `?` | Search, project, commands, help |
| `space`, `f`, `S` | Agents view: mark, filter, sort and group |
| `ctrl-e`, `ctrl-s` | In forms: open `$EDITOR`, save |
| `ctrl-t`, `ctrl-c` | Next theme, quit |

Press `?` in any view for the full list. Every key can be rebound.

### Mouse and layout

- **Mouse:** click to select, click again to open. Tabs, footer hints and dialog buttons are clickable; the wheel scrolls.
- **Copy:** drag to select text and it is copied to the clipboard (OSC 52). Hold shift for your terminal's own selection.
- **Markdown:** descriptions, goals, notes and agent summaries render headings, lists, task lists, code blocks, tables, quotes and links.
- **Small terminals:** below about 110 columns the board shows three stages and follows the focus; below about 70, one stage with a strip of all five.

## ⌨️ Command line

```text
tms project  add | edit | list | show
tms task     add | edit | list | show | move | block | archive | criterion | note | branch
tms run | resume | attach | stop | agents | prompts
tms diff | approve | reject | feedback | audit | usage | brief
tms agent    next | claim | progress | log | decide | criterion | evidence | usage | submit | release
tms config [--default | --keys | --icons] | get <key> | set <key> <value>
```

Add `--json` to any command that reports data, and run `tms <command> --help` for its options.

| Exit status | Meaning |
|---|---|
| `0` | OK |
| `1` | Failure |
| `2` | Bad input |
| `3` | Not found |
| `4` | Not allowed |
| `5` | Claim conflict |
| `6` | tmux or agent runner missing |

## 🤖 Working with agents

### Sessions

- Each agent runs in a session named `<role>@<branch>-<be|fe>`, for example `dev@feat/t-1-coupon-codes-be`.
- Role, side, runner, model and starting prompt are chosen per agent: `-a dev:be:opus@claude#tests-first`. One task may run its agents on different runners; the start dialog's **RUNNER** column starts on the task's runner (or `agent.default_runner`) and offers every configured one, and **MODEL** offers that runner's `models`.
- Full-stack tasks use the same branch in both repositories, with one or more agents per side.
- Evidence is run by TMS itself (`tms agent evidence --run "cargo test"`); a failing check blocks submit.
- **Review needs every acceptance criterion met.** The last agent's submit, and a person's move to Review, are refused while a criterion is open. Agents tick them with `tms agent criterion <n>`.
- **Extra prompt per agent:** the start dialog has an **EXTRA PROMPT** column, and resuming (`R`) asks for one per agent. It is added after the agent's prompt and may use the placeholders below.
- An agent silent for 15 minutes is marked stale and can be resumed or taken over.

**Back to TMS from an agent:** press `Ctrl-q`, or click **⏎ back to tms** at the right of the agent's tmux status bar. It returns to the tmux session TMS runs in, or detaches when TMS is not inside tmux. `Ctrl-b d` still works. TMS sets the key and button up when it opens a session; they act only in sessions TMS opened, so elsewhere `Ctrl-q` reaches the program as usual.

**Watching several agents at once:**

- **Agents view:** mark them with `space`, then press `A`.
- **From a task:** pick **All side by side** when attaching.
- **CLI:** `tms attach <session>...` or `tms attach --task T-1`.

**Reopening a past agent** (any state, any stage, after a reboot too):

- **List:** `tms agents` lists every agent ever started, including those whose terminal is gone.
- **Watch conversation (read-only):** `tms reopen <session> --watch` prints its conversation straight from the stored transcript. Nothing is started, written or created, and no tokens are used.
- **Resume conversation:** `tms reopen <session>` opens the agent in its own conversation (`claude --resume {conversation}`) in a new terminal, so you can prompt it. What you type is added to that conversation. The agent is not claimed and the task does not move; use `tms resume` to put it back to work on the task.
- **Missing folder:** if the agent's folder was removed, resuming is refused and only watch is offered. tms never recreates the folder.
- **TUI** (board, task details and Agents view):
  - `s` **Start agent**: new agents on the task.
  - `R` **Resume conversation**: stopped or stale agents go back to work on the task with a prompt; finished agents (submitted, or the task is Done) continue in their own conversation. Either way it writes to their transcript. An agent still running in tmux is not restarted: with a prompt, the prompt is typed into its terminal; either way you are attached to it. The CLI does the same: `tms resume T-1 [session] -p "prompt"`.
  - `W` **Watch conversation**: read-only, from the stored transcript. No tokens, nothing created or changed.
  - `X` **Stop agent**: one, or all running, working and stale ones.
  - `A` on an agent whose terminal is gone asks **Watch conversation** or **Resume conversation**.

### Worktrees

- **One worktree per task branch** per repository, next to it: `~/src/plexor-api.feat-t-1-coupon-codes`.
- **The repository itself** stays on its own branch.
- **Agents on the same side** share the worktree.
- An existing worktree of the branch is reused, including the main checkout if it already has the branch.
- `tms task branch T-1 --worktree` creates the worktree without starting an agent.
- TMS never removes worktrees. After merging, use `wt remove` or `git worktree remove`.

Each project has a **Worktrunk** setting: `auto` (default), `on` or `off`. Set it in the project form or with `tms project add|edit --worktrunk auto|on|off`; `tms project show` tells you what `auto` resolves to on this machine.

| Setting | What TMS does |
|---|---|
| **on**, or **auto** with [`wt`](https://github.com/max-sixty/worktrunk) on `PATH` | Runs `wt switch <branch> --create --base <base> --no-cd --yes`: Worktrunk creates the worktree and runs its hooks. A failing hook stops the start. |
| **off**, or **auto** without `wt` | Creates the branch from the project's base branch and runs `git worktree add`. |

### Starting prompts

The first message a new agent receives comes from a template. Five ship in [`templates/`](templates):

| Template | Use it for |
|---|---|
| `default` | General work |
| `plan-first` | A written plan before any code |
| `tests-first` | Test-driven work |
| `bugfix` | Reproducing and fixing a bug |
| `small-steps` | Small, reviewable commits with progress after each |

- **Pick one** in the **PROMPT** column of the start dialog, or on the CLI with `-a role:stack[:model]#<name>` per agent or `tms run --prompt <name>`.
- **List them** with `tms prompts`. The fallback is `agent.default_prompt`.
- **Add your own** as `~/.config/tms/templates/<name>.md`; a built-in name replaces that template. Short ones can go inline as `[prompts] name = "..."`.
- **Resumed agents** that keep their conversation get a fixed "carry on" prompt instead.

```markdown
You are {session} on {task} ({title}) in {project}, working in {workdir} on {branch}.
Read {brief}, run `tms agent claim {task}`, keep commits small and explain each one.
```

- **Placeholders:** `{session}`, `{task}`, `{title}`, `{project}`, `{branch}`, `{base}`, `{brief}`, `{workdir}`, `{role}`, `{stack}`. Other braces (JSON, code) are left alone; a misspelt placeholder is a config error.
- **Other agents:** `{agents}` lists every agent on the task as `@session-name`. `{@<role>-<be|fe>}` names one: `{@dev-fe}` becomes `@dev@feat/t-1-coupon-codes-fe`, and `{@qa-be-2}` is the second qa agent on the backend.

```markdown
You are {session}. The team on {task}: {agents}.
Agree the API shape with {@dev-fe} before you write the endpoint.
```

### tmux

- Agents always run in tmux; there is nothing to choose or configure.
- **Installed when missing:** the TUI, `tms run`, `tms resume` and `tms attach` check for tmux first. If it is missing, TMS installs it with the first package manager it finds (`brew`, `apt-get`, `dnf`, `yum`, `pacman`, `zypper` or `apk`, through `sudo` when not root), then carries on. If that fails, nothing starts and TMS prints how to install it by hand (exit status `6`). Agent commands (`tms agent ...`) never install anything.
- **Side by side:** attaching to several agents opens a `tms-view` session with one pane per agent. Detach one pane with the prefix twice (`ctrl-b ctrl-b d`).
- **Agents keep running** when the view closes or the next side-by-side attach replaces it.

## ⚙️ Configuration

- **File:** `~/.config/tms/config.toml`, merged over the built-in defaults. Write only what you change.
- **Inspect:** `tms config --default` prints every setting with comments; `tms config` prints what TMS actually uses. See also [`config.example.toml`](config.example.toml).
- **In the TUI:** press `6` for the Configuration view, grouped as ui, agent, rewrite, runners, prompts, keys, time, icons, pricing and file. `/` searches it (fuzzy: `tmzn` finds `time.timezone`), `f` shows one category or only the settings you changed, `esc` clears both. `h`/`l` jump between categories, `enter` edits a setting, a template or the whole file (`ctrl-e` opens `$EDITOR`), `n` adds a template. The runners section lists one row per runner: `enter` edits it, `n` adds as many as you like and `d d` removes one (a built-in runner goes back to its defaults). Icons are a grid. Pricing is a table, one row per model, with a bar comparing input + output prices; faint prices are unset and follow their fallback. On a model, `enter` edits all its prices in one form, `n` adds a model and `d d` removes one (a built-in model goes back to its default prices). Changes are checked before they are saved and apply at once.
- **From the shell:** `tms config set time.timezone Europe/Berlin`, `tms config get keys.quit`, `tms config set pricing."my-model".input 3`. Lists are comma separated (`tms config set keys.quit "ctrl-c, Z Z"`); templates are `tms config set prompts.<name> "..."`.
- **Back to the default:** set a value to nothing (`tms config set keys.quit ""`).
- **Safe edits:** your comments and layout are kept, and a value that does not validate is refused without writing anything.
- **A broken file:** commands stop with the reason (exit 2); the TUI opens on the defaults and says why, so you can fix it there.

### Task writing agent

```toml
[rewrite]
runner = "claude"   # any entry of [runners] with a one-shot `print` command (all built-ins have one)
model = "haiku"     # empty: the runner's own default (built-in default: sonnet)
# prompt = """..."""  # {request} is what you wrote; `tms config --default` shows the built-in one
```

### Date and time

Times are stored in UTC. The `[time]` table only changes how they are shown, on every screen and in briefs, audit output and errors.

```toml
[time]
date_format = "%d/%m/%Y"     # strftime: %Y-%m-%d (default), %m/%d/%Y, %d %b %Y
time_format = "12h"          # 24h (default) | 12h
timezone = "Europe/Berlin"   # any IANA zone; daylight saving is followed. Default UTC
```

### Example

```toml
[ui]
theme = "catppuccin-mocha"  # tokyo-night | tokyo-night-storm | tokyo-night-day | catppuccin-mocha | gruvbox-dark
icons = "nerd"              # auto | nerd | unicode | ascii

[agent]
default_runner = "claude"
default_role = "dev"
default_prompt = "tests-first"
require_evidence = true     # agents must attach passing evidence before submit
lease_secs = 900            # silent this long = stale

[keys]                      # `tms config --keys` lists every action
quit = ["ctrl-c", "Z Z"]
start-agents = ["s", "f5"]

[themes.mine]               # your own theme, based on a built-in one
base = "tokyo-night"
accent = "#ff9e64"

[prompts]                   # an inline starting prompt
review-ready = "You are {session} on {task}. Read {brief}, run `tms agent claim {task}`, and submit only with passing tests."

[pricing."my-local-model*"] # US dollars per million tokens
input = 0.0
output = 0.0
cache_read = 0.0
```

### Settings at a glance

| Setting | Options |
|---|---|
| **Theme** | `tokyo-night` (default), `tokyo-night-storm`, `tokyo-night-day`, `catppuccin-mocha`, `gruvbox-dark`, or your own |
| **Icons** | `auto`, `nerd`, `unicode` or `ascii` |
| **Keys** | Every action can be rebound, key sequences included |
| **Runners** | claude, codex, pi, omp and opencode are built in; add your own under `[runners.<name>]`. See [docs/runners.md](docs/runners.md) for each runner and how to find its model names |
| **Task writing** | Runner, model and prompt under `[rewrite]` |
| **Pricing** | US dollars per million tokens per model. Costs are estimates, not your invoice. |

## 🛠️ Development

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings
cargo test          # end-to-end tests need tmux and git
```

**Architecture:** `domain` (rules) → `services` (use cases) → `infra` (SQLite, git, shell), with `cli` and `tui` on top.

**Screenshots** are rendered from the real UI, not drawn by hand:

```sh
TMS_SHOTS=/tmp/shots cargo test --lib shots -- --ignored
python3 docs/render_shots.py /tmp/shots docs/screenshots   # needs Pillow, fontTools and JetBrains Mono
```

## 📄 License

[MIT](LICENSE)
