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

## 📦 Install

| Tool | Used for |
|---|---|
| Rust 1.89 or newer | Building TMS. SQLite is bundled. |
| git | Branches and worktrees for agents. |
| [tmux](https://github.com/tmux/tmux) | Where agents run. Installed automatically when missing. |
| [Claude Code](https://docs.anthropic.com/en/docs/claude-code) | The default agent runner, and the default agent for writing tasks. [Other runners](docs/runners.md) work too. |

The board and the CLI work without tmux and an agent runner; you need them only
to start agents and to write tasks with AI.

```sh
git clone https://github.com/SmilingBytes/task-management-system.git
cd task-management-system
cargo install --path .
```

## 🚀 Quick start

### In the TUI

1. **Open the board:** run `tms`.
2. **Add a project:** press `5` for Projects, then `n`. Enter the name and the repository paths.
3. **Create a task:** press `1` for the board, then `n`. Describe the task in your own words and press `enter`; an agent writes the title and all sections. Press `>` to move it to **Ready**.
4. **Start agents:** select the task and press `s`. Pick side, model and prompt per agent, then **Start**.
5. **Watch them work:** press `4` for Agents. Mark agents with `space` and press `A` to attach side by side. `ctrl-q` brings you back.
6. **Review:** press `3`, open the task, check the diff with `D`, then press `a` to approve or `r` to request changes.

### On the command line

```sh
# 1. Add a project (one repository: --path; or --backend and --frontend)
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

A task moves **Backlog → Ready → In progress → Review → Done**. Agents claim it,
report and submit; it reaches Review only when its evidence passed and every
criterion is met, and only a person moves it to Done.

## 📚 Documentation

| Guide | What is in it |
|---|---|
| [Terminal UI](docs/tui.md) | Views, keys, mouse, and writing tasks with AI |
| [Working with agents](docs/agents.md) | How a task moves, sessions, review, worktrees, starting prompts, tmux |
| [Agent runners](docs/runners.md) | Claude Code, Codex, pi, omp, opencode and your own |
| [Command line reference](docs/cli.md) | Every command and option, `--json`, exit status |
| [Configuration](docs/configuration.md) | Every setting, themes, keys, date and time, pricing |
| [Development](docs/development.md) | Building, testing, architecture, screenshots |

## 📄 License

[MIT](LICENSE)
