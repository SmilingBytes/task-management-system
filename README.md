<div align="center">

# tms

**A task board for people and AI agents, right in your terminal.**

Plan work, hand it to coding agents, watch them run, and review the result,
all from one keyboard-driven TUI and a scriptable CLI.

[![CI](https://github.com/SmilingBytes/task-management-system/actions/workflows/ci.yml/badge.svg)](https://github.com/SmilingBytes/task-management-system/actions/workflows/ci.yml)
![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

![The tms board: tasks in Backlog, Ready, In progress, Review and Done](docs/screenshots/board.png)

</div>

## Contents

- [Why tms](#why-tms)
- [Features](#features)
- [Installation](#installation)
- [Quick start](#quick-start)
- [How it works](#how-it-works)
- [Terminal UI](#terminal-ui)
- [Command line](#command-line)
- [Working with agents](#working-with-agents)
- [Configuration](#configuration)
- [Development](#development)
- [License](#license)

## Why tms

AI coding agents are fast, but keeping track of several of them is not. tms gives
every piece of work a clear brief, runs each agent in its own git worktree,
records what it did, and leaves the final decision to a person.

- **One place for the work.** Goal, constraints, acceptance criteria and definition of done live on the task.
- **Agents report as they go.** Progress, decisions, logs and test evidence arrive through the CLI.
- **People stay in charge.** Only a person approves a task, and tms never pushes.
- **Local and simple.** One Rust binary, one SQLite file, no server, no account.

## Features

| | |
|---|---|
| **Tasks** | Goal, constraints, acceptance criteria, definition of done, type, priority, stack, progress, notes, logs and evidence. Duplicate a task, or create a follow-up that links back to it. |
| **Kanban board** | Backlog → Ready → In progress → Review → Done, plus blocked and archived. |
| **Agents** | Claim a task, work in a git worktree of its branch, report progress, decisions and evidence, then submit for review. |
| **Review** | Criteria, verification and the diff side by side. Approval can merge the branch locally. |
| **Audit trail** | Every change by a person or an agent is recorded. |
| **Cost tracking** | Tokens and estimated cost per task, with cached tokens priced separately. |
| **Terminal UI** | Keyboard and mouse, Markdown rendering, five themes, fully rebindable keys. |
| **CLI** | Every action is scriptable, with `--json` output and stable exit codes. |

## Installation

**Requirements**

| Need | Why |
|---|---|
| Rust 1.89 or newer | To build tms. SQLite is bundled. |
| git | Branches and worktrees for agents. |
| [tmux](https://github.com/tmux/tmux) | Default session host for running agents. Other hosts are supported. |
| [Claude Code](https://docs.anthropic.com/en/docs/claude-code) | Default agent runner. |

The board and CLI work without tmux and Claude Code; you only need them to start agents.

**Build and install**

```sh
git clone https://github.com/SmilingBytes/task-management-system.git
cd task-management-system
cargo install --path .
```

**Teach your agents the workflow** (optional): copy the agent skill to Claude Code.

```sh
cp -r skills/tms ~/.claude/skills/tms
```

## Quick start

1. **Add a project** with its backend and frontend repositories:

   ```sh
   tms project add shop --backend ~/src/shop-api --frontend ~/src/shop-web
   ```

2. **Create a task** and mark it ready:

   ```sh
   tms task add "Coupon codes" -p shop --stack full-stack --ready \
       --goal "Customers can redeem a coupon at checkout" \
       -c "A valid code reduces the total"
   ```

3. **Start agents** on it, one worktree per repository on the same branch:

   ```sh
   tms run T-1 -a dev:be:opus -a ui:fe:sonnet
   ```

4. **Watch them work** side by side, or open the board:

   ```sh
   tms attach --task T-1
   tms
   ```

5. **Review and approve** once the agents submit:

   ```sh
   tms approve T-1 --merge
   ```

## How it works

```text
 Backlog ──▶ Ready ──▶ In progress ──▶ Review ──▶ Done
                        agents work     a person
                        and report      approves
```

1. A person writes the task and moves it to **Ready**.
2. `tms run` creates the branch and worktrees, then starts each agent in its own session with a brief.
3. The agent claims the task, which moves it to **In progress**, and reports progress, decisions and evidence.
4. The agent submits. The task moves to **Review** only if its evidence passed.
5. A person approves it (**Done**, optionally merged locally) or requests changes.

## Terminal UI

Run `tms` to open the board. The design follows one rule: **colour marks state, not decoration.** Only the stage dot, the progress bar and the agent state are coloured, and the selected card is the only one with an accent border. Each card says what is going on: running agents, `ready to start`, `paused`, or why it is blocked.

| Task detail | Start agents |
|---|---|
| ![Task detail](docs/screenshots/detail.png) | ![Start agents dialog](docs/screenshots/start.png) |

| Review | Agents |
|---|---|
| ![Review queue](docs/screenshots/review.png) | ![Agents view](docs/screenshots/agents.png) |

| List | Project settings |
|---|---|
| ![Task list](docs/screenshots/list.png) | ![Project settings](docs/screenshots/project.png) |

### Keys

| Keys | Action |
|---|---|
| `1`–`5` | Board, list, review, agents, projects |
| `h j k l`, `g g`, `G` | Move |
| `enter`, `esc` | Open, back |
| `n`, `e`, `d d` | New, edit, archive |
| `>`, `<`, `b` | Next stage, previous stage, block |
| `s`, `R`, `A`, `X` | Start, resume, attach to, stop agents |
| `a`, `r`, `D` | Approve, request changes, diff |
| `/`, `p`, `:`, `?` | Search, project, commands, help |
| `space`, `f`, `S` | Agents view: mark, filter by status or task, group by task, status or host |
| `ctrl-t`, `ctrl-c` | Next theme, quit |

Press `?` in any view for the full list. Every key can be rebound.

### Mouse and layout

- **Mouse:** click to select, click again to open. Tabs, footer hints and dialog buttons are clickable, and the wheel scrolls.
- **Copy:** drag to select text; it is copied to the clipboard (OSC 52). Hold shift to use your terminal's own selection.
- **Markdown:** descriptions, goals, notes and agent summaries render headings, lists, task lists, code blocks, tables, quotes and links.
- **Small terminals:** under about 110 columns the board shows three stages and follows the focus; under about 70, one stage with a strip of all five.

## Command line

```text
tms project  add | edit | list | show
tms task     add | edit | list | show | move | block | archive | criterion | note | branch
tms run | resume | attach | stop | agents | hosts | prompts
tms diff | approve | reject | audit | usage | brief
tms agent    next | claim | progress | log | decide | criterion | evidence | usage | submit | release
tms config [--default | --keys | --icons]
```

- Add `--json` to any command that reports data.
- Run `tms <command> --help` for options.

| Exit status | Meaning |
|---|---|
| `0` | OK |
| `1` | Failure |
| `2` | Bad input |
| `3` | Not found |
| `4` | Not allowed |
| `5` | Claim conflict |
| `6` | Session host or agent runner missing |

## Working with agents

### Sessions

- Each agent runs in a session named `<role>@<branch>-<be|fe>`, for example `dev@feat/t-1-coupon-codes-be`.
- Role, side, model and starting prompt are chosen per agent: `-a dev:be:opus#tests-first`.
- Full-stack tasks use the same branch in both repositories, with one or more agents per side.
- Evidence is run by tms itself (`tms agent evidence --run "cargo test"`). A failing check blocks submit.
- An agent that stays silent for 15 minutes is marked stale and can be resumed or taken over.

**Watching several agents at once:** mark them with `space` in the agents view and press `A`, pick **All side by side** when attaching from a task, or run `tms attach <session>...` / `tms attach --task T-1`.

### Worktrees

Each repository gets one worktree per task branch, next to it (for example `~/src/shop-api.feat-t-1-coupon-codes`). The repository itself stays on its branch, and agents on the same side share the worktree.

Each project has a **Worktrunk** setting: `auto` (default), `on` or `off`. Set it in the project form or with `tms project add|edit --worktrunk auto|on|off`. `tms project show` tells you what `auto` resolves to on this machine.

| Setting | What tms does |
|---|---|
| **on**, or **auto** with [`wt`](https://github.com/max-sixty/worktrunk) on `PATH` | Runs `wt switch <branch> --create --base <base> --no-cd --yes`. Worktrunk creates the branch and worktree, applies its path template and runs its hooks. `--yes` approves the project's hooks because there is no terminal to ask in. A failing hook stops the start and shows Worktrunk's message. |
| **off**, or **auto** without `wt` | Creates the branch from the project's base branch and runs `git worktree add`. |

- An existing worktree of the branch is reused, including the main checkout if it already has the branch.
- `tms task branch T-1 --worktree` creates the worktree without starting an agent.
- tms never removes worktrees. After merging, use `wt remove` or `git worktree remove`.

### Starting prompts

The first message a new agent receives comes from a template. Five ship in [`templates/`](templates):

| Template | Use it for |
|---|---|
| `default` | General work |
| `plan-first` | Writing a plan before any code |
| `tests-first` | Test-driven work |
| `bugfix` | Reproducing and fixing a bug |
| `small-steps` | Small, reviewable commits with progress after each |

Pick one per agent in the **PROMPT** column of the start dialog, with `-a role:stack[:model]#<name>`, or with `tms run --prompt <name>` for agents that name none. `tms prompts` lists them with their text, and `agent.default_prompt` sets the fallback.

To add your own, create `~/.config/tms/templates/<name>.md`. A file with a built-in name replaces it.

```markdown
You are {session} on {task} ({title}) in {project}, working in {workdir} on {branch}.
Read {brief}, run `tms agent claim {task}`, keep commits small and explain each one.
```

- **Placeholders:** `{session}`, `{task}`, `{title}`, `{project}`, `{branch}`, `{base}`, `{brief}`, `{workdir}`, `{role}`, `{stack}`. Other braces (JSON, code) are left alone; a misspelt placeholder is a config error.
- **Inline prompts:** short ones can go in the config as `[prompts] name = "..."`.
- **Resumed agents** that keep their conversation get a fixed "carry on" prompt instead.

### Session hosts

| Host | Status |
|---|---|
| `tmux` | Default. Tested end to end. Supports side-by-side view. |
| `herdr`, `rex`, `tuios` | Presets written from their documentation. |
| Your own | Any command templates you define in the config. |

- Hosts are not bundled. If the chosen host is missing, nothing starts and tms prints how to install it.
- The host is chosen before start, saved on the task and reused on resume.
- **Side by side:** a host with `split_start` and `split_add` (tmux has both) opens a `tms-view` session with one pane per agent, each a nested attach. Detach the inner client by pressing the prefix twice (`ctrl-b ctrl-b d`). The next side-by-side attach replaces the view; the agents keep running either way.

## Configuration

tms reads `~/.config/tms/config.toml` and merges it over the defaults. Start from [`config.example.toml`](config.example.toml), or print the defaults with `tms config --default`.

| Setting | Options |
|---|---|
| **Theme** | `tokyo-night` (default), `tokyo-night-storm`, `tokyo-night-day`, `catppuccin-mocha`, `gruvbox-dark`, or your own |
| **Icons** | `nerd`, `unicode` or `ascii` |
| **Keys** | Every action can be rebound, key sequences included |
| **Pricing** | US dollars per million tokens per model. Costs are estimates, not your invoice. |

## Development

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings
cargo test          # end-to-end tests need tmux and git
```

**Architecture:** `domain` (rules) → `services` (use cases) → `infra` (SQLite, git, shell), with `cli` and `tui` on top.

**Screenshots** in this README are rendered from the real UI, not drawn by hand:

```sh
TMS_SHOTS=/tmp/shots cargo test --lib shots -- --ignored
python3 docs/render_shots.py /tmp/shots docs/screenshots   # needs Pillow, fontTools and JetBrains Mono
```

## License

[MIT](LICENSE)
