<div align="center">

# Banai

**A task board for people and AI coding agents, in your terminal.**

Say what you need in plain words. An agent turns it into a task, other agents
build it and test it, and the work waits for your approval. All from one
keyboard-driven TUI or a scriptable CLI.

[![CI](https://github.com/SmilingBytes/task-management-system/actions/workflows/ci.yml/badge.svg)](https://github.com/SmilingBytes/task-management-system/actions/workflows/ci.yml)
![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

![The Banai board for the plexor project: tasks in every stage, with running, paused and blocked work](docs/screenshots/board.png)

</div>

## 💡 Why Banai

- **Plain words in, finished work out.** Describe the task; an agent writes the goal, constraints, criteria and definition of done.
- **Isolated agents.** Each agent works in its own git worktree of the task branch.
- **Agents prove their work.** Progress, decisions, logs and test results arrive as they go; failing tests block the hand-over.
- **People stay in charge.** Only a person approves a task, and Banai never pushes.
- **Local and simple.** One Rust binary and one SQLite file. No server, no account.

## 📦 Install

| Tool | Used for |
|---|---|
| Rust 1.89 or newer | Building Banai. SQLite is bundled. |
| git | Branches and worktrees for agents. |
| [tmux](https://github.com/tmux/tmux) | Where agents run. Installed automatically when missing. |
| [Claude Code](https://docs.anthropic.com/en/docs/claude-code) | The default agent. [Codex, pi, omp, opencode or your own](docs/runners.md) work too. |

```sh
git clone https://github.com/SmilingBytes/task-management-system.git
cd task-management-system
cargo install --path .
```

The board and the CLI work without tmux and an agent; you need them only to
start agents and to write tasks with AI.

## 🚀 Quick start

1. **Open the board:** run `banai`.
2. **Add a project:** press `4` for Projects, then `n`. Enter the name and the repository paths.
3. **Describe a task:** press `1` for the board, then `n`. Write what you need and press `enter`; an agent writes the task. Press `>` to move it to **Ready**.
4. **Start agents:** select the task and press `s`, then **Start**.
5. **Watch them work:** press `3` for Agents, then `A` to attach. `ctrl-q` brings you back.
6. **Review:** press `2`, check the diff with `D`, then `a` to approve or `r` to request changes.

## 🔄 How it works

```text
 Backlog ──▶ Ready ──▶ In progress ──▶ Review ──▶ Done
                        agents build,   you
                        test, report    approve
```

1. You describe the task (or write it yourself) and move it to **Ready**.
2. Banai creates the branch and a worktree per repository, then starts each agent with a brief.
3. Agents claim the task, implement it, run the tests and report progress and evidence.
4. The task reaches **Review** only when the tests passed and every acceptance criterion is met.
5. You approve it (**Done**, optionally merged locally) or send it back with feedback.

More: [Working with agents](docs/agents.md).

## 🪄 Writing tasks with AI

![The new-task form with Rewrite task details on: one free-text field instead of the title and five sections, and two attached files](docs/screenshots/rewrite.png)

The new-task form opens with **Rewrite task details** on: one field for the
task in your own words (`ctrl-e` opens `$EDITOR`).

1. Write what you need, the way you would tell a colleague.
   Optionally press `enter` on **Attach files** to pick files in the file chooser, or `ctrl-e` to write their paths in `$EDITOR` (on a server); each pick adds to the list (any format but `.exe` and `.deb`), and the agent reads them.
2. Press `enter`. An agent writes a short **title** plus **Goal**, **Description**, **Constraints**, **Definition of Done** and **Acceptance Criteria**, and the task is created.
3. If the agent fails, nothing is created and your text stays in the form with the reason.

Switch it off to fill the fields yourself. By default it runs `claude -p --model sonnet`;
the agent, model and prompt are [settings](docs/configuration.md#task-writing-agent).

## 🖥️ Terminal UI

Run `banai`. Five views, one key each: `1` tasks (board or list, `v` switches), `2` review,
`3` agents, `4` projects, `5` configuration.

| Task detail | Start agents |
|---|---|
| ![Task detail: goal, description, criteria, agents and token usage](docs/screenshots/detail.png) | ![Start agents dialog: role, side, runner, model and prompt per agent](docs/screenshots/start.png) |

| Review | Agents |
|---|---|
| ![Review queue: summary, criteria, test results and changes](docs/screenshots/review.png) | ![Agents view: every session with state, progress, heartbeat and cost](docs/screenshots/agents.png) |

| List | Project settings |
|---|---|
| ![Task list with stage, progress, priority, agents and cost](docs/screenshots/list.png) | ![Project form with repositories and base branch](docs/screenshots/project.png) |

| Keys | Action |
|---|---|
| `h j k l`, `enter`, `esc` | Move, open, back |
| `n`, `e`, `>`, `<` | New, edit, next stage, previous stage |
| `s`, `A`, `X` | Start agents, attach, stop |
| `a`, `r`, `D` | Approve, request changes, diff |
| `/`, `:`, `?` | Search, commands, help |

Mouse works too: click to select, drag to copy. Every key can be rebound.
More: [Terminal UI](docs/tui.md).

## 🤖 Working with agents

- **Pick per agent:** role, side (backend or frontend), runner, model and starting prompt, in the start dialog or as `-a dev:be:opus@claude#tests-first`.
- **Full-stack tasks** use the same branch in both repositories, with agents on each side.
- **Watch side by side:** mark agents with `space` in the Agents view and press `A`.
- **Reopen any past agent:** `R` resumes its conversation, `W` reads it without using tokens.
- **Starting prompts:** `default`, `plan-first`, `tests-first`, `bugfix`, `small-steps`, `feature`, `refactor` and `review` ship with Banai; add your own.

More: [Working with agents](docs/agents.md) and [Agent runners](docs/runners.md).

## ⚙️ Configuration

![The configuration view, grouped by category](docs/screenshots/config.png)

Everything can be configured from the TUI: press `5`, find a setting with `/`,
press `enter` to change it. Changes are checked before they are saved and apply
at once.

Or edit `~/.config/banai/config.toml`; write only what you change:

```toml
[ui]
theme = "catppuccin-mocha"   # tokyo-night (default), tokyo-night-storm, tokyo-night-day, gruvbox-dark
icons = "nerd"               # auto | nerd | unicode | ascii

[agent]
default_runner = "claude"
default_prompt = "tests-first"

[time]
timezone = "Europe/Berlin"
```

Or from the shell: `banai config set time.timezone Europe/Berlin`.
More: [Configuration](docs/configuration.md).

## ⌨️ Command line

Everything in the TUI is scriptable, with `--json` output and stable exit codes:

```sh
banai project add plexor --backend ~/src/plexor-api --frontend ~/src/plexor-web
banai task add "Coupon codes" -p plexor --stack full-stack --ready \
    --goal "Customers can redeem a coupon at checkout" \
    -c "A valid code reduces the total"
banai run T-1 -a dev:be:opus -a ui:fe:sonnet   # start agents
banai attach --task T-1                         # watch them
banai approve T-1 --merge                       # approve and merge locally
```

More: [Command line reference](docs/cli.md).

## 📚 Documentation

| Guide | What is in it |
|---|---|
| [Terminal UI](docs/tui.md) | Views, every key, mouse, writing tasks with AI |
| [Working with agents](docs/agents.md) | Task flow, sessions, review, worktrees, starting prompts, tmux |
| [Agent runners](docs/runners.md) | Claude Code, Codex, pi, omp, opencode and your own |
| [Command line reference](docs/cli.md) | Every command and option, `--json`, exit status |
| [Configuration](docs/configuration.md) | Every setting, themes, keys, date and time, pricing |
| [Development](docs/development.md) | Building, testing, architecture, screenshots |

## 📄 License

[MIT](LICENSE)
