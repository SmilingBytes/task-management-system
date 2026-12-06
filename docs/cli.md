# Command line reference

Every action in Banai is scriptable. Run `banai` with no command to open the
[terminal UI](tui.md); run `banai <command> --help` for the options of any command.

```text
banai [tui]
banai project  add | edit | list | show
banai task     add | edit | list | show | move | block | unblock | progress
             | archive | restore | criterion | note | branch
banai run | resume | attach | reopen | stop | agents | prompts
banai diff | approve | reject | feedback | audit | usage | brief
banai agent    next | claim | heartbeat | progress | log | decide | evidence
             | criterion | usage | submit | release
banai config [--default | --keys | --icons] | get <key> | set <key> <value>
banai completions <bash | elvish | fish | powershell | zsh>
```

## Global options

Every command accepts these:

| Option | Meaning |
|---|---|
| `--json` | Print machine-readable JSON instead of text |
| `--db <FILE>` | Database file (default: `$XDG_DATA_HOME/banai/banai.db`) |
| `--config <FILE>` | Configuration file (default: `$XDG_CONFIG_HOME/banai/config.toml`, or `$BANAI_CONFIG`). A file given here must exist. |

## Exit status

| Exit status | Meaning |
|---|---|
| `0` | OK |
| `1` | Failure |
| `2` | Bad input |
| `3` | Not found |
| `4` | Not allowed in the current state |
| `5` | Claim conflict, or claim lost |
| `6` | tmux or agent runner not installed |

## Projects

| Command | What it does |
|---|---|
| `banai project add <name>` | Create a project |
| `banai project edit <project>` | Change a project (`--name`, `--archive`, `--restore`, `--unset-meta <key>` and the options below) |
| `banai project list [--all]` | List projects; `--all` includes archived ones |
| `banai project show <project>` | Show one project, including what Worktrunk `auto` resolves to here |

Options of `add` and `edit`:

| Option | Meaning |
|---|---|
| `-d, --description <text>` | Description |
| `--stack <stack>` | `backend`, `frontend`, `fullstack` or `standalone`. On `add` it is inferred from the paths given. Only full-stack projects let a task pick its stack. |
| `--path <path>` | Repository of a standalone project (one repository or monorepo) |
| `--backend <path>`, `--frontend <path>` | Backend and frontend repositories. On `edit`, `""` clears a path. |
| `--base <branch>` | Branch that task branches start from and merge into |
| `--meta <key=value>` | Extra metadata, repeatable |
| `--worktrunk <auto\|on\|off>` | Make task worktrees with Worktrunk; see [Worktrees](agents.md#worktrees) |

## Tasks

| Command | What it does |
|---|---|
| `banai task add <title> -p <project>` | Create a task in Backlog (`--ready` for Ready) |
| `banai task edit <task>` | Change a task (`--title`, `-p` and the options below) |
| `banai task list` | List tasks: `-p <project>`, `--stage`, `--stack`, `--search <text>` (title, branch or id), `--all` (include archived) |
| `banai task show <task>` | Show a task with criteria, agents, evidence and notes |
| `banai task move <task> <stage>` | Move to `backlog`, `ready`, `in-progress` or `review` |
| `banai task block <task> -m <why>` | Mark as blocked |
| `banai task unblock <task>` | Clear the blocked flag |
| `banai task progress <task> <0-100>` | Set progress by hand |
| `banai task archive <task>` | Archive (cancel) a task |
| `banai task restore <task>` | Restore an archived task |
| `banai task criterion add\|rm\|check\|uncheck <task> ...` | Manage acceptance criteria by number |
| `banai task note <task> <text>` | Add a note |
| `banai task branch <task>` | Create the task branch in its repositories: `--checkout` also checks it out in the repository itself, `--worktree` gives it its own worktree as `banai run` does |

Options of `add` and `edit`:

| Option | Meaning |
|---|---|
| `-t, --type <type>` | `feature`, `fix`, `hotfix`, `refactor`, `chore`, `docs`, `test` or `perf` |
| `-s, --stack <stack>` | `backend`, `frontend` or `full-stack` |
| `--priority <p>` | `low`, `normal`, `high` or `urgent` |
| `--model <model>` | Preferred AI model (`""` clears it) |
| `--link <url>` | External link (`""` clears it) |
| `--branch <branch>` | Git branch (default: `<type>/t-<id>-<slug>`) |
| `-d, --description`, `--goal`, `--constraints`, `--dod` | The task sections; `--dod` is the definition of done |
| `-c, --criterion <text>` | Acceptance criterion, repeatable (`add` only) |

## Agents

Agents are given as `role:stack[:model][@runner][#prompt]`, for example
`dev:be:opus@claude#tests-first`. See [Working with agents](agents.md).

| Command | What it does |
|---|---|
| `banai run <task> -a <agent>...` | Start agents inside tmux. `--runner` and `--prompt` apply to agents that name none. If the task branch already exists, it asks whether to use it (default yes); `--reuse` or `--new-branch` answers up front, and without a terminal one of them is required. `--file <path>` (repeatable) lists the file in every started agent's first prompt; `.exe` and `.deb` are refused. |
| `banai resume <task> [session]... [-p <text>]` | Resume stopped or stale agents (default: every resumable or running one). The text is added to a restarted agent's prompt or typed into a running one, which is then attached to. |
| `banai attach [session]...` | Attach to a running agent; two or more open side by side. `--task <task>` attaches every running agent of the task. |
| `banai reopen <session>` | Open any past agent in its own conversation to prompt it. `--watch` prints the conversation read-only instead. |
| `banai stop <session> [-m <why>]` | Stop a running agent; it stays resumable |
| `banai agents [--task <task>]` | List every agent session ever started |
| `banai prompts` | List the starting prompts |

## Review

| Command | What it does |
|---|---|
| `banai diff <task> [--patch]` | Show what the task branch changes; `--patch` prints the full patch |
| `banai approve <task> [--merge] [-m <text>]` | Approve a task in Review (Done). `--merge` also merges into the base branch locally; Banai never pushes. |
| `banai reject <task> -m <what to change>` | Send a task in Review back with feedback (see below) |
| `banai feedback <task> [--run]` | Show the feedback dispatches of a task; `--run` delivers the saved one |
| `banai audit <task>` | Show the audit trail |
| `banai usage [task] [--no-collect]` | Token usage and estimated cost; `--no-collect` skips reading the runners' transcripts first |
| `banai brief <task> [--as <session>]` | Print the brief an agent works from |

Options of `reject`:

| Option | Meaning |
|---|---|
| `--stage <stage>` | `in-progress` (default) runs the chosen agents now; `ready` and `backlog` save the choice for `banai feedback <task> --run` |
| `--resume <session>` | Hand the feedback to an earlier agent, keeping its conversation; repeatable |
| `--restart <session>` | Restart an earlier agent with a fresh conversation; repeatable |
| `--new <agent>` | Start a new agent with the feedback; repeatable |

## Agent commands

Used by agents to report on their task. `--as` defaults to `$BANAI_AGENT` and the
task to `$BANAI_TASK`; both are set when Banai starts the agent.

| Command | What it does |
|---|---|
| `banai agent next [-p <project>] [--stack be\|fe]` | Tasks you could pick up, most urgent first |
| `banai agent claim <task>` | Take a task (`--as`, or `--role` and `--stack`; `--model`) |
| `banai agent heartbeat [-m <text>]` | Say you are still working |
| `banai agent progress <0-100> [-m <text>]` | Report progress |
| `banai agent log <message> [--level info\|warn\|error]` | Append to the execution log |
| `banai agent decide <text>` | Record a decision and why |
| `banai agent evidence --title <title>` | Attach proof: `--kind test\|command\|file\|link\|note`, `--run <command>` (Banai runs it and records the real output and exit status), or `--body` with `--passed`/`--failed` |
| `banai agent criterion <n> [--undo]` | Tick (or untick) an acceptance criterion |
| `banai agent usage --model <model>` | Report token usage, for runners Banai cannot read: `--input`, `--output`, `--cache-write`, `--cache-write-1h`, `--cache-read`, `--id` (the same id again replaces it) |
| `banai agent submit -m <summary>` | Hand over for review |
| `banai agent release [-m <why>]` | Give the task back unfinished |

## Configuration

| Command | What it does |
|---|---|
| `banai config` | Print the merged configuration Banai uses |
| `banai config --default` | Print the built-in defaults, with comments |
| `banai config --keys` | List every action with its keys |
| `banai config --icons` | List every icon in its three tiers |
| `banai config get <key>` | Print one setting, such as `time.timezone` or `prompts.default` |
| `banai config set <key> <value>` | Change one setting; it is checked before it is saved |

See [Configuration](configuration.md) for the settings.
