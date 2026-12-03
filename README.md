# tms

A task board for people and AI agents, in the terminal. One Rust binary with a
keyboard- and mouse-driven TUI and a full CLI over a local SQLite database.

![Board](docs/screenshots/board.png)

## What it does

- **Tasks**: goal, constraints, acceptance criteria, definition of done, type, priority, stack, progress, notes, logs, evidence.
- **Kanban**: Backlog → Ready → In progress → Review → Done, plus blocked and archived.
- **Agents**: claim a task, work on its git branch, report progress, decisions and evidence, submit for review.
- **Review**: only a person approves; approval can merge the branch locally (never pushes).
- **Audit**: every change by a person or an agent is recorded.
- **Cost**: tokens and estimated cost per task, with cached tokens priced separately.

## Install

```sh
cargo install --path .     # Rust 1.80+, SQLite is bundled
```

Starting agents also needs a session host (tmux by default) and an agent runner (Claude Code by default).

## Quick start

```sh
tms project add shop --backend ~/src/shop-api --frontend ~/src/shop-web
tms task add "Coupon codes" -p shop --stack full-stack --ready \
    --goal "Customers can redeem a coupon at checkout" \
    -c "A valid code reduces the total"
tms run T-1 -a dev:be:opus -a ui:fe:sonnet   # one agent per repository, same branch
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

| Keys | Action |
|---|---|
| `1`–`5` | board, list, review, agents, projects |
| `h j k l`, `g g`, `G` | move |
| `enter`, `esc` | open, back |
| `n`, `e`, `d d` | new, edit, archive |
| `>`, `<`, `b` | next stage, previous stage, block |
| `s`, `R`, `A`, `X` | start, resume, attach to, stop agents |
| `a`, `r`, `D` | approve, request changes, diff |
| `/`, `p`, `:`, `?` | search, project, commands, help |
| `ctrl-t`, `ctrl-c` | next theme, quit |

The mouse works too: click to select and click again to open, click tabs, footer hints and dialog buttons, scroll with the wheel, and drag to select text, which is copied to the clipboard (OSC 52). Hold shift to use your terminal's own selection instead. Descriptions, goals, notes and agent summaries are rendered as Markdown: headings, lists, task lists, code blocks, tables, quotes and links. Under about 110 columns the board shows three stages and slides with the focus; under about 70, one stage under a strip of all five.

## CLI

```
tms project  add | edit | list | show
tms task     add | edit | list | show | move | block | archive | criterion | note | branch
tms run | resume | attach | stop | agents | hosts
tms diff | approve | reject | audit | usage | brief
tms agent    next | claim | progress | log | decide | criterion | evidence | usage | submit | release
tms config [--default | --keys | --icons]
```

- `--json` on every command that reports data.
- Exit status: `0` ok · `1` failure · `2` bad input · `3` not found · `4` not allowed · `5` claim conflict · `6` host or runner missing.

## Agents

- Session name: `<role>@<branch>-<be|fe>`, e.g. `dev@feat/t-1-coupon-codes-be`.
- Full-stack tasks use the same branch in both repositories, one or more agents per side.
- Role, side and model are chosen per agent at start.
- Evidence is run by tms (`tms agent evidence --run "cargo test"`); a failing check blocks submit.
- A silent agent goes stale after 15 minutes and can be resumed or taken over.
- Agent skill: [`skills/tms/SKILL.md`](skills/tms/SKILL.md) (copy to `~/.claude/skills/tms`).

## Session hosts

- Not bundled: `tmux` (default), `herdr`, `rex`, `tuios`, or your own command templates.
- Chosen before start, saved on the task, reused on resume.
- If the host is not installed, nothing starts and tms prints how to install it.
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
python3 docs/render_shots.py /tmp/shots docs/screenshots   # needs Pillow and JetBrains Mono
```

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings
cargo test          # end-to-end tests need tmux and git
```

Layout: `domain` (rules) → `services` (use cases) → `infra` (SQLite, git, shell), with `cli` and `tui` on top.

## Licence

MIT
