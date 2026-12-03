# tms

A task board for people and AI agents, in the terminal. One Rust binary with a
keyboard- and mouse-driven TUI and a full CLI over a local SQLite database.

![Board](docs/screenshots/board.png)

## What it does

- **Tasks**: goal, constraints, acceptance criteria, definition of done, type, priority, stack, progress, notes, logs, evidence.
- **Kanban**: Backlog → Ready → In progress → Review → Done, plus blocked and archived.
- **Agents**: claim a task, work in a git worktree of its branch, report progress, decisions and evidence, submit for review.
- **Review**: only a person approves; approval can merge the branch locally (never pushes).
- **Audit**: every change by a person or an agent is recorded.
- **Cost**: tokens and estimated cost per task, with cached tokens priced separately.

## Install

```sh
cargo install --path .     # Rust 1.89+, SQLite is bundled
```

Starting agents also needs a session host (tmux by default) and an agent runner (Claude Code by default).

## Quick start

```sh
tms project add shop --backend ~/src/shop-api --frontend ~/src/shop-web
tms task add "Coupon codes" -p shop --stack full-stack --ready \
    --goal "Customers can redeem a coupon at checkout" \
    -c "A valid code reduces the total"
tms run T-1 -a dev:be:opus -a ui:fe:sonnet   # one worktree per repository, same branch
tms run T-2 -a dev:be#tests-first -a qa:be#bugfix   # a starting prompt per agent (tms prompts lists them)
tms attach --task T-1                        # every running agent of T-1, side by side
tms                                          # open the board
tms approve T-1 --merge                      # after review
```

## TUI

The look follows one rule: colour marks state, not decoration. Tasks are rounded cards, and the selected card is the only one with an accent border. A stage dot, a progress bar and the agent state are the only coloured parts of a card. A card says what is going on: a bar and the running agents, `ready to start`, `paused` when its agents stopped, or the reason it is blocked. The header shows running and paused counts and overall progress. Views are pill tabs, and every hint is a key cap.

| Task | Start agents |
|---|---|
| ![Task](docs/screenshots/detail.png) | ![Start agents](docs/screenshots/start.png) |

| Review | Agents |
|---|---|
| ![Review](docs/screenshots/review.png) | ![Agents](docs/screenshots/agents.png) |

| List | Project settings |
|---|---|
| ![List](docs/screenshots/list.png) | ![Project settings](docs/screenshots/project.png) |

| Keys | Action |
|---|---|
| `1`–`5` | board, list, review, agents, projects |
| `h j k l`, `g g`, `G` | move |
| `enter`, `esc` | open, back |
| `n`, `e`, `d d` | new, edit, archive |
| `>`, `<`, `b` | next stage, previous stage, block |
| `s`, `R`, `A`, `X` | start, resume, attach to, stop agents |
| `space`, `/`, `f`, `S` | agents view: mark, search, filter by status or task, group by task, status or host |
| `a`, `r`, `D` | approve, request changes, diff |
| `/`, `p`, `:`, `?` | search, project, commands, help |
| `ctrl-t`, `ctrl-c` | next theme, quit |

The mouse works too: click to select and click again to open (in the agents view, click an agent again to attach to it; in a task's details, click an agent in the sidebar to attach), click tabs, footer hints and dialog buttons, scroll with the wheel, and drag to select text, which is copied to the clipboard (OSC 52). Hold shift to use your terminal's own selection instead. Descriptions, goals, notes and agent summaries are rendered as Markdown: headings, lists, task lists, code blocks, tables, quotes and links. Under about 110 columns the board shows three stages and slides with the focus; under about 70, one stage under a strip of all five.

## CLI

```
tms project  add | edit | list | show
tms task     add | edit | list | show | move | block | archive | criterion | note | branch
tms run | resume | attach | stop | agents | hosts | prompts
tms diff | approve | reject | feedback | audit | usage | brief
tms agent    next | claim | progress | log | decide | criterion | evidence | usage | submit | release
tms config [--default | --keys | --icons]
```

- `--json` on every command that reports data.
- Exit status: `0` ok · `1` failure · `2` bad input · `3` not found · `4` not allowed · `5` claim conflict · `6` host or runner missing.

## Agents

- Session name: `<role>@<branch>-<be|fe>`, e.g. `dev@feat/t-1-coupon-codes-be`.
- Full-stack tasks use the same branch in both repositories, one or more agents per side.
- Role, side, model and starting prompt are chosen per agent at start (`-a dev:be:opus#tests-first` on the command line).
- Several agents can be watched at once, one pane each in a single window: mark them with `space` in the agents view and press `A`, pick **All side by side** when attaching from a task, or run `tms attach <session>...` / `tms attach --task T-1`.
- Each repository gets one worktree per task branch, next to it (`~/src/shop-api.feat-t-1-coupon-codes`); the repository itself stays on its branch. Agents on the same side share the worktree.
- Evidence is run by tms (`tms agent evidence --run "cargo test"`); a failing check blocks submit.
- A silent agent goes stale after 15 minutes and can be resumed or taken over.
- Review feedback goes to the agents you pick (the `r` dialog, or `tms reject T-1 -m "…" --resume <session> --restart <session> --new dev:be`). `--stage in-progress` (default) delivers it at once: an earlier agent is resumed in its own conversation with the feedback as its prompt (an open terminal of an idle agent is ended first; only an agent still mid-work gets it typed in through the host's `send` template), a new agent gets it appended to its starting prompt. `--stage ready|backlog` only saves the choice; run it with `tms feedback T-1 --run` or `R` in the TUI. `tms feedback T-1` shows each dispatch and what happened per agent; a failed one keeps the feedback and retries only the agents not reached. Until the next submit, every agent started or resumed on the task gets the open feedback in its prompt.
- Agent skill: [`skills/tms/SKILL.md`](skills/tms/SKILL.md) (copy to `~/.claude/skills/tms`).

## Worktrees and Worktrunk

Each project has a **Worktrunk** setting: `auto` (default), `on` or `off`. Set it in the project form or with `tms project add|edit --worktrunk auto|on|off`; `tms project show` says what `auto` comes to on this machine.

- **On** (or `auto` with [`wt`](https://github.com/max-sixty/worktrunk) on `PATH`): tms runs `wt switch <branch> --create --base <base> --no-cd --yes`, so Worktrunk makes the branch and the worktree and runs its hooks. `--yes` approves the project's hooks, as there is no terminal to ask in. Worktrunk's worktree path template applies. A failing hook stops the start and shows Worktrunk's message.
- **Off** (or `auto` without `wt`): tms creates the branch from the project's base branch and runs `git worktree add`.
- An existing worktree of the branch is reused, including the main checkout if it already has the branch. `tms task branch T-1 --worktree` creates it without starting an agent.
- tms does not remove worktrees; after merging, use `wt remove` or `git worktree remove`.

## Starting prompts

The first message a new agent receives comes from a template. Five ship in [`templates/`](templates): `default`, `plan-first`, `tests-first`, `bugfix` and `small-steps`. Each agent gets its own: the **PROMPT** column of the start dialog, `-a role:stack[:model]#<name>`, or `tms run --prompt <name>` for agents that name none; `tms prompts` lists them with their text, and `agent.default_prompt` names the one used when none is picked.

Add your own as `~/.config/tms/templates/<name>.md` (a file named like a built-in replaces it):

```markdown
You are {session} on {task} ({title}) in {project}, working in {workdir} on {branch}.
Read {brief}, run `tms agent claim {task}`, keep commits small and explain each one.
```

- Placeholders: `{session}`, `{task}`, `{title}`, `{project}`, `{branch}`, `{base}`, `{brief}`, `{workdir}`, `{role}`, `{stack}`. Other braces (JSON, code) are left alone; a misspelt name is a config error.
- Short ones can also go inline in the config: `[prompts] name = "..."`.
- Resumed agents that keep their conversation get a fixed "carry on" prompt instead.

## Session hosts

- Not bundled: `tmux` (default), `herdr`, `rex`, `tuios`, or your own command templates.
- Chosen before start, saved on the task, reused on resume.
- If the host is not installed, nothing starts and tms prints how to install it.
- Side by side: a host with `split_start` and `split_add` (tmux has them) opens a view session `tms-view` with one pane per agent, each a nested attach. Detach the inner client with the prefix pressed twice (`ctrl-b ctrl-b d`); the next side-by-side attach replaces the view. The agents keep running either way.
- Only tmux is tested end to end; the other presets are written from their documentation.

## Configuration

`~/.config/tms/config.toml`, merged over the defaults. See [`config.example.toml`](config.example.toml).

- **Themes**: `tokyo-night` (default), `tokyo-night-storm`, `tokyo-night-day`, `catppuccin-mocha`, `gruvbox-dark`, or your own.
- **Icons**: `nerd`, `unicode` or `ascii`.
- **Keys**: every action can be rebound, sequences included.
- **Pricing**: US dollars per million tokens per model; estimates, not your invoice.

## Development

The README screenshots are rendered from the real UI, not drawn by hand:

```sh
TMS_SHOTS=/tmp/shots cargo test --lib shots -- --ignored
python3 docs/render_shots.py /tmp/shots docs/screenshots   # needs Pillow, fontTools and JetBrains Mono
```

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings
cargo test          # end-to-end tests need tmux and git
```

Layout: `domain` (rules) → `services` (use cases) → `infra` (SQLite, git, shell), with `cli` and `tui` on top.

## Licence

MIT
