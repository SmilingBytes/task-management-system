<div align="center">

# TMS

**A task board for people and AI agents, right in your terminal.**

Plan work, hand it to coding agents, watch them run, and review the result
from one keyboard-driven TUI or a scriptable CLI.

[![CI](https://github.com/SmilingBytes/task-management-system/actions/workflows/ci.yml/badge.svg)](https://github.com/SmilingBytes/task-management-system/actions/workflows/ci.yml)
![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

![The TMS board: three tasks in every stage, with running, paused and blocked work](docs/screenshots/board.png)

</div>

## Why TMS

- **One place for the work:** goal, constraints, acceptance criteria and definition of done live on the task.
- **Isolated agents:** each agent works in its own git worktree of the task branch.
- **Reports as they go:** agents send progress, decisions, logs and test evidence through the CLI.
- **People stay in charge:** only a person approves a task, and TMS never pushes.
- **Local and simple:** one Rust binary, one SQLite file, no server, no account.

## Features

| | |
|---|---|
| **Tasks** | Goal, constraints, criteria, definition of done, type, priority, stack, progress, notes, logs and evidence. Duplicate a task or create a linked follow-up. |
| **Kanban board** | Backlog → Ready → In progress → Review → Done, plus blocked and archived. |
| **Agents** | Claim a task, work in a git worktree, report progress and evidence, then submit for review. |
| **Review** | Criteria, verification and the diff side by side. A task reaches Review only with every criterion met. Approval can merge the branch locally. |
| **Audit trail** | Every change by a person or an agent is recorded. |
| **Cost tracking** | Tokens and estimated cost per task, with cached tokens priced separately. |
| **Terminal UI** | Keyboard and mouse, Markdown rendering, five themes, rebindable keys. |
| **Configuration** | A Configuration view groups every setting by category (ui, time, agent, hosts, runners, keys, icons, prompts, pricing) and saves changes checked, with your comments kept. |
| **Date and time** | Your date format, 12- or 24-hour clock and IANA timezone on every screen, daylight saving included. |
| **Agent teamwork** | Prompts can name the other agents on the task as `@session-name`, and each agent can get its own extra prompt when started or resumed. |
| **CLI** | Every action is scriptable, with `--json` output and stable exit codes. |

## Installation

**Requirements**

| Need | Why |
|---|---|
| Rust 1.89 or newer | Builds TMS. SQLite is bundled. |
| git | Branches and worktrees for agents. |
| [tmux](https://github.com/tmux/tmux) | Default session host for agents. Other hosts are supported. |
| [Claude Code](https://docs.anthropic.com/en/docs/claude-code) | Default agent runner. |

- The board and CLI work without tmux and Claude Code.
- You only need them to start agents.

**Build and install**

```sh
git clone https://github.com/SmilingBytes/task-management-system.git
cd task-management-system
cargo install --path .
```

**Teach your agents the workflow** (optional):

```sh
cp -r skills/tms ~/.claude/skills/tms
```

## Quick start

### In the TUI

1. **Open the board:** run `tms`.
2. **Add a project:** press `5` for Projects, then `n`. Fill in the name and the backend and frontend repository paths.
3. **Create a task:** press `1` for the board, then `n`. Save with `ctrl-s`, then press `>` to move it to **Ready**.
4. **Start agents:** select the task and press `s`. Pick side, model and prompt per agent, then **Start**.
5. **Watch them work:** press `4` for Agents. Mark agents with `space`, press `A` to attach side by side.
6. **Review:** press `3`, open the task, check the diff with `D`, then `a` to approve or `r` to request changes.

### On the command line

1. **Add a project:**

   ```sh
   tms project add plexor --backend ~/src/plexor-api --frontend ~/src/plexor-web
   ```

2. **Create a ready task:**

   ```sh
   tms task add "Coupon codes" -p plexor --stack full-stack --ready \
       --goal "Customers can redeem a coupon at checkout" \
       -c "A valid code reduces the total"
   ```

3. **Start agents**, one worktree per repository on the same branch:

   ```sh
   tms run T-1 -a dev:be:opus -a ui:fe:sonnet
   ```

4. **Watch them work:**

   ```sh
   tms attach --task T-1
   ```

5. **Approve** once the agents submit:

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
2. `tms run` creates the branch and worktrees, then starts each agent with a brief.
3. The agent claims the task (**In progress**) and reports progress, decisions and evidence.
4. The agent submits. The task moves to **Review** only if its evidence passed.
5. A person approves it (**Done**, optionally merged locally) or requests changes.

## Terminal UI

Run `tms` to open the board.

- **Colour marks state, not decoration:** only the stage dot, progress bar and agent state are coloured.
- **One accent border:** the selected card is the only highlighted one.
- **Cards say what is going on:** running agents, `ready to start`, `paused`, or why it is blocked.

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
tms diff | approve | reject | feedback | audit | usage | brief
tms agent    next | claim | progress | log | decide | criterion | evidence | usage | submit | release
tms config [--default | --keys | --icons] | get <key> | set <key> <value>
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
- Evidence is run by TMS itself (`tms agent evidence --run "cargo test"`). A failing check blocks submit.
- **Review needs every acceptance criterion met.** The last agent's submit (and a person's move to Review) is refused while a criterion is open; agents tick them with `tms agent criterion <n>`.
- **Extra prompt per agent:** the start dialog has an **EXTRA PROMPT** column, and resuming (`R`) asks for one per agent. It is added after the agent's prompt and may use the placeholders below.
- An agent that stays silent for 15 minutes is marked stale and can be resumed or taken over.

**Watching several agents at once:**

- **Agents view:** mark them with `space`, then press `A`.
- **From a task:** pick **All side by side** when attaching.
- **CLI:** `tms attach <session>...` or `tms attach --task T-1`.

### Worktrees

- **One worktree per task branch** per repository, next to it, for example `~/src/plexor-api.feat-t-1-coupon-codes`.
- **The repository itself** stays on its own branch.
- **Agents on the same side** share the worktree.

**Worktrunk setting** per project: `auto` (default), `on` or `off`.

- **Set it** in the project form or with `tms project add|edit --worktrunk auto|on|off`.
- **Check it:** `tms project show` tells you what `auto` resolves to on this machine.

| Setting | What TMS does |
|---|---|
| **on**, or **auto** with [`wt`](https://github.com/max-sixty/worktrunk) on `PATH` | Runs `wt switch <branch> --create --base <base> --no-cd --yes`: Worktrunk creates the worktree and runs its hooks. A failing hook stops the start. |
| **off**, or **auto** without `wt` | Creates the branch from the project's base branch and runs `git worktree add`. |

- An existing worktree of the branch is reused, including the main checkout if it already has the branch.
- `tms task branch T-1 --worktree` creates the worktree without starting an agent.
- TMS never removes worktrees. After merging, use `wt remove` or `git worktree remove`.

### Starting prompts

The first message a new agent receives comes from a template. Five ship in [`templates/`](templates):

| Template | Use it for |
|---|---|
| `default` | General work |
| `plan-first` | Writing a plan before any code |
| `tests-first` | Test-driven work |
| `bugfix` | Reproducing and fixing a bug |
| `small-steps` | Small, reviewable commits with progress after each |

- **Pick one in the TUI:** the **PROMPT** column of the start dialog.
- **Pick one on the CLI:** `-a role:stack[:model]#<name>` per agent, or `tms run --prompt <name>` for the rest.
- **List them:** `tms prompts` shows each with its text.
- **Fallback:** `agent.default_prompt` in the config.
- **Add your own:** create `~/.config/tms/templates/<name>.md`. A built-in name replaces that template.

```markdown
You are {session} on {task} ({title}) in {project}, working in {workdir} on {branch}.
Read {brief}, run `tms agent claim {task}`, keep commits small and explain each one.
```

- **Placeholders:** `{session}`, `{task}`, `{title}`, `{project}`, `{branch}`, `{base}`, `{brief}`, `{workdir}`, `{role}`, `{stack}`. Other braces (JSON, code) are left alone; a misspelt placeholder is a config error.
- **Other agents, for collaboration:** `{agents}` lists every agent on the task as `@session-name`, comma separated; agents started together all see each other. `{@<role>-<be|fe>}` names one agent: `{@dev-fe}` becomes `@dev@feat/t-1-coupon-codes-fe`, `{@qa-be-2}` the second qa agent on the backend.

```markdown
You are {session}. The team on {task}: {agents}.
Agree the API shape with {@dev-fe} before you write the endpoint.
```
- **Inline prompts:** short ones can go in the config as `[prompts] name = "..."`.
- **Rewrite task details:** the new-task form opens with *Rewrite task details* on (switch it off for the usual fields): write the task in your own words (`ctrl-e` opens `$EDITOR`). `enter` runs the `[rewrite]` agent once (its runner's `print` command, `claude -p` by default) and creates the task from the Goal, Description, Constraints, Definition of Done and Acceptance Criteria it writes, plus a short title (at most 24 characters, like a branch name) that fits a board card. A failed or incomplete answer creates nothing and keeps your text. Set `rewrite.runner`, `rewrite.model` and `rewrite.prompt` (`{request}` is your text) in the Configuration view or with `tms config set`.
- **Resumed agents** that keep their conversation get a fixed "carry on" prompt instead.

### Session hosts

| Host | Status |
|---|---|
| `tmux` | Default. Tested end to end. Supports side-by-side view. |
| `herdr`, `rex`, `tuios` | Presets written from their documentation. |
| Your own | Any command templates you define in the config. |

- Hosts are not bundled. If the chosen host is missing, nothing starts and TMS prints how to install it.
- The host is chosen before start, saved on the task and reused on resume.
- **Side by side:** a host with `split_start` and `split_add` (tmux has both) opens a `tms-view` session, one pane per agent.
- **Detach one pane:** press the prefix twice (`ctrl-b ctrl-b d`).
- **Agents keep running** when the view closes or the next side-by-side attach replaces it.

## Configuration

- **File:** `~/.config/tms/config.toml`, merged over the built-in defaults. Write only what you change.
- **Defaults:** `tms config --default` prints every setting with comments.
- **Merged result:** `tms config` prints what TMS actually uses.
- **Full example:** [`config.example.toml`](config.example.toml).
- **In the TUI:** press `6` for the Configuration view, grouped by category: ui, time, agent, rewrite, hosts, runners, keys, icons, prompts and pricing. `h`/`l` jump between categories, `enter` edits a setting, a template or the whole file (`ctrl-e` opens `$EDITOR`), `n` adds a template. Changes are checked before they are saved and apply at once. Theme colours are edited in the file.
- **From the shell:** `tms config set time.timezone Europe/Berlin`, `tms config get keys.quit`, `tms config set pricing."my-model".input 3`. Lists are comma separated (`tms config set keys.quit "ctrl-c, Z Z"`). Templates: `tms config set prompts.<name> "..."`.
- **Back to the default:** set a value to nothing (`tms config set keys.quit ""`).
- **Edits keep your file's comments and layout.** A value that does not validate is refused and nothing is written.
- **A broken file:** commands stop with the reason (exit 2); the TUI opens on the defaults and says why, so you can fix it there. `tms config set` works on a broken file too.

### Date and time

Times are stored in UTC. The `[time]` table only changes how they are shown, everywhere: board, list, task detail, agents, `tms task show`, `tms audit`, task briefs and error messages.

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
default_host = "tmux"       # tmux | herdr | tuios | rex, or your own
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
| **Hosts and runners** | Add your own under `[hosts.<name>]` and `[runners.<name>]` |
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
