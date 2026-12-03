# tms

A task board for people and AI agents, in the terminal.

People describe the work, start agents on it and approve the result. Agents
claim a task, work on its git branch, report progress, decisions and evidence,
and hand it over for review. Every step is written to an audit trail. `tms`
is one binary with a keyboard-driven terminal UI and a complete command line;
both work on the same local SQLite database.

```
 tms   1 Board  2 List  3 Review 1  4 Agents 1  5 Projects                              ▣ all projects

 ○ Backlog  1           ◎ Ready  2             ◐ In progress  1        ◑ Review  1            ● Done  0
────────────────────── ────────────────────── ─────────────────────── ────────────────────── ───────────
▌T-2 – Fix cart total   T-1 – Coupon codes     T-5 – Search box        T-4 – Order history
▌feat · be ────   0%    feat · full ──   0%    feat · fe ━━──  40%     feat · be ━━━━ 100%
▌⊘ waiting for design   shop                   ▶ dev·fe                ✓ dev·be  $0.15

 n new   enter open   s start agents   > advance   / search   p project   : commands   ? help    $ 0.15
```

## Install

```sh
cargo install --path .        # Rust 1.80 or newer; SQLite is bundled
tms completions zsh > ~/.zfunc/_tms    # bash, zsh, fish, elvish, powershell
```

Nothing else is required to manage tasks. To start agents from `tms` you
need a session host (tmux by default) and an agent runner (Claude Code by
default); see [Session hosts and runners](#session-hosts-and-runners).

## Quick start

```sh
tms project add shop --backend ~/src/shop-api --frontend ~/src/shop-web

tms task add "Coupon codes" -p shop --stack full-stack --type feature --ready \
    --goal "Customers can redeem a coupon at checkout" \
    --constraints "No change to the orders table" \
    -c "A valid code reduces the total" \
    -c "An expired code is refused with a clear message" \
    --dod "Tests pass; reviewed"
# T-1 · branch feat/t-1-coupon-codes

tms run T-1 -a dev:be:opus -a dev:fe:sonnet   # one agent per repository, same branch
tms agents                                    # who is working, progress, last sign of life
tms attach 'dev@feat/t-1-coupon-codes-be'     # look over the agent's shoulder

tms diff T-1          # when the task reaches Review: what the branch changes
tms usage T-1         # tokens and estimated cost
tms approve T-1 --merge
```

Or run `tms` and do the same from the board: `n` new task, `s` start agents,
`A` attach, `3` review queue, `a` approve.

## Concepts

| | |
|---|---|
| **Project** | A name, a description, a backend and/or frontend repository path, a base branch and free-form metadata. |
| **Task** | Title, project, type (feature, fix, hotfix, refactor, chore, docs, test, perf), priority, stack (backend, frontend, full-stack), goal, constraints, acceptance criteria, definition of done, progress, optional model and link, notes, execution log, evidence. |
| **Stage** | Backlog → Ready → In progress → Review → Done. A task can also be blocked (with a reason) or archived. |
| **Branch** | One name per task, `<type>/t-<n>-<slug>`, used in both repositories of a full-stack task. |
| **Agent session** | One agent on one side of a task, named `<role>@<branch>-<be\|fe>`, for example `dev@feat/t-1-coupon-codes-be`. A second agent with the same role and side gets `-2`. |

The lifecycle is enforced. Starting or claiming moves a task to In progress.
It reaches Review only when every agent on it has submitted, and an agent
cannot submit without evidence, or while its latest run of a check is failing. Only a person approves; approval can merge
the branch into the base branch locally (`--merge`, a merge commit, never a push; a conflicting merge is aborted and reported). Rejecting
sends the task back with feedback, which the agents' next brief includes.

## Terminal UI

Views: `1` board, `2` list, `3` review queue, `4` agents, `5` projects.
`enter` opens a task with the tabs Overview (description, criteria, agents,
usage), Activity (the audit trail), Logs, Evidence and Notes.

| Keys | |
|---|---|
| `h j k l`, arrows, `g g`, `G`, `ctrl-d`, `ctrl-u` | move |
| `enter`, `esc` / `q` | open, back |
| `n`, `e`, `d d` | new, edit, archive |
| `>`, `<`, `m`, `b` | next stage, previous stage, move to, block |
| `c`, `space` | add criterion, tick criterion |
| `s`, `R`, `A`, `X`, `F` | start agents, resume, attach, stop, follow log |
| `a`, `r`, `D` | approve, request changes, diff |
| `/`, `p`, `f`, `S`, `v` | search, project, stack filter, sort, board/list |
| `y y`, `y b`, `o` | copy id, copy branch, open link |
| `:`, `?`, `ctrl-t`, `ctrl-r`, `ctrl-c` | command palette, help, next theme, refresh, quit |

In forms, `tab` moves between fields, `ctrl-e` opens the field in `$EDITOR`,
`ctrl-s` saves. The start dialog lets you pick the session host and runner
and add (`ctrl-a`) or remove (`ctrl-x`) agents, each with a role, a side and
a model. The host and runner you choose are saved on the task and used again
by resume.

The board refreshes by itself while agents report, so it can stay open next
to them.

## Command line

```
tms                      open the terminal UI
tms project  add | edit | list | show
tms task     add | edit | list | show | move | block | unblock | progress
             archive | restore | criterion | note | branch
tms run T-1 -a role:side[:model] [--host H] [--runner R]
tms resume T-1 · tms attach <session> · tms stop <session> · tms agents · tms hosts
tms diff T-1 · tms approve T-1 [--merge] · tms reject T-1 -m "…"
tms audit T-1 · tms usage [T-1] · tms brief T-1
tms agent    next | claim | heartbeat | progress | log | decide | criterion
             evidence | usage | submit | release
tms config [--default | --keys | --icons] · tms completions <shell>
```

Every command that reports data takes `--json`. `--db` and `--config` (or `TMS_DB` and
`TMS_CONFIG`) select other files. `tms <command> --help` documents each option.

| Exit status | Meaning |
|---|---|
| 0 | done |
| 1 | git, database or I/O failure |
| 2 | bad input or configuration |
| 3 | not found |
| 4 | not allowed in the current state |
| 5 | claim conflict or claim lost |
| 6 | session host or agent runner not installed |

With `--json`, errors are printed to stderr as
`{"error": {"code", "exit", "message"}}`.

## Agents

An agent talks to `tms` through `tms agent …`. When `tms run` starts it,
`TMS_TASK` and `TMS_AGENT` are set and the agent is told to read
`tms brief`, which contains the task, its repository, the branch and the
protocol:

```sh
tms agent claim
tms agent progress 40 -m "model and migration done"
tms agent decide "Store codes upper-case: lookups stay case-insensitive"
tms agent criterion 1
tms agent evidence --kind test --title "unit tests" --run "cargo test"
tms agent submit -m "Coupons work at checkout. Not done: admin UI."
```

`evidence --run` executes the command and stores its real output and exit
status. Evidence without `--run` is marked as self-reported.

A claim is a lease (15 minutes by default) renewed by every report. A session
that goes quiet is shown as stale and can be resumed (`tms resume`, `R`) or
taken over with `tms agent claim T-1 --as <session>`. Claiming is atomic: of
two agents asking for the same session name, one gets exit status 5.

[`skills/tms/SKILL.md`](skills/tms/SKILL.md) teaches an agent this protocol.
For Claude Code, copy the directory to `~/.claude/skills/tms` (or to
`.claude/skills/tms` in a repository).

## Session hosts and runners

`tms` does not embed a terminal multiplexer and does not bundle one. A
**session host** is the program each agent runs in; a **runner** is the agent
program. Both are command templates in the configuration.

```
$ tms hosts
HOST    STATUS         NOTES
tmux    installed      default
herdr   not installed  untested preset; curl -fsSL https://herdr.dev/install.sh | sh
rex     not installed  untested preset; See https://rex.superlogical.com for installation
tuios   not installed  untested preset; Arch: yay -S tuios-bin
```

Choosing a host that is not installed changes nothing and says what to do:

```
$ tms run T-1 --host herdr
error: Session host 'herdr' is not installed: the `herdr` command was not found on your PATH.
  To install it: curl -fsSL https://herdr.dev/install.sh | sh · macOS/Linux: brew install herdr
  Or pick a host you already have: tmux
  Nothing was started.
```

The tmux preset and the Claude Code runner are covered by end-to-end tests.
The herdr, rex and tuios presets were written from their documentation and
have not been run against the real programs; they are marked as untested
until you confirm them (set `untested = false`) or correct their templates.
Add any other host or runner with a `[hosts.<name>]` or `[runners.<name>]`
table; see [`config.example.toml`](config.example.toml).

## Tokens and cost

`tms usage` shows input, output, cache-write and cache-read tokens per task,
agent and model, with an estimated cost. Cached tokens are priced at their
own rates (cache reads, 5-minute and 1-hour cache writes), not as plain input.

- Claude Code sessions are read from their transcripts automatically; each
  response is counted once, however often it is collected.
- Other runners report with `tms agent usage --model … --input … --output …
  --cache-read … --cache-write …`.

Prices are the `[pricing]` tables of the configuration, in US dollars per
million tokens. They are estimates from published list prices, not your
invoice; a model without a price shows its tokens and no cost. Change them
if your rates differ.

## Configuration

`~/.config/tms/config.toml` is merged over the built-in defaults.
`tms config --default` prints the defaults with comments, `tms config` the
merged result. See [`config.example.toml`](config.example.toml).

- **Themes**: `tokyo-night` (default), `tokyo-night-storm`, `tokyo-night-day`,
  `catppuccin-mocha`, `gruvbox-dark`, or your own under `[themes.<name>]` or
  in `~/.config/tms/themes/<name>.toml`.
- **Icons**: `icons = "auto" | "nerd" | "unicode" | "ascii"`. `auto` asks
  once on first start whether the Nerd Font glyphs render. Single icons can
  be replaced under `[icons]`.
- **Keys**: `[keys]` rebinds any action, including sequences such as `g g`.
  `tms config --keys` lists the actions.

Data lives in `~/.local/share/tms/tms.db` (SQLite, WAL mode), so the UI and
any number of agents can use it at the same time.

## Architecture

```
src/
  domain/     entities, the stage machine, session names, branch names, cost arithmetic; no I/O
  ports.rs    Clock, Shell, Git: what the use cases need from the outside
  services/   use cases: projects, tasks, agents, review, launch, usage, brief
  infra/      SQLite store, git and shell adapters, transcript reader
  config/     defaults, merging, themes, icons
  cli/        argument grammar, text and JSON rendering, exit statuses
  tui/        state (pure key handling), drawing, event loop
```

Dependencies point inwards. The use cases take the clock, shell and git as
traits, so tests run them with fakes. The store is a concrete SQLite type;
tests use an in-memory database instead of a mock. The terminal UI keeps its
state apart from the terminal: `Ui::handle_key` returns an effect (attach,
editor, copy, open link, quit) that the event loop performs.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test                 # the end-to-end tests need tmux and git
cargo llvm-cov --summary-only
```

The tests are unit tests next to the code, command-line integration tests in
`tests/cli.rs` (the built binary against real git repositories and a real
tmux server with scripted agents) and terminal tests in `tests/tui.rs` (the
UI running in a tmux pane).

## Licence

MIT
