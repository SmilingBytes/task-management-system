# Working with agents

## How a task moves

```text
 Backlog ──▶ Ready ──▶ In progress ──▶ Review ──▶ Done
                        agents work     a person
                        and report      approves
```

1. A person writes the task (or has an agent [write it](tui.md#writing-tasks-with-ai)) and moves it to **Ready**.
2. `banai run` (or `s` in the TUI) creates the branch and worktrees, then starts each agent with a brief. If the branch already exists before the first start, Banai asks first: Enter or `y` uses it and its worktree; `n` leaves it alone and moves the task to a new branch `<branch>-2` (or the next free number).
3. The agent claims the task (**In progress**) and reports progress, decisions and evidence.
4. The agent submits. The task moves to **Review** only when its evidence passed and every criterion is met.
5. A person approves it (**Done**, optionally merged locally) or requests changes. Banai never pushes.

Blocked and archived tasks sit outside this flow until they are unblocked or restored.

## Sessions

- Each agent runs in a session named `<role>-<branch>-<be|fe>` in lower-case kebab form (`/` and other characters in the branch become `-`), for example `dev-feat-t-1-coupon-codes-be`. Agents of a standalone project (one repository) have no side: the start dialog hides it, `--agent dev` needs none, and the name has no stack segment (`dev-feat-t-1-coupon-codes`). A second agent with the same role, branch and side gets `-2`, then `-3`. A role is 1-24 lower-case letters or digits, starting with a letter; any role is allowed, not only `dev`, `qa` and the like.
- Role, side, model, runner and starting prompt are chosen per agent: `-a dev:be:opus@claude#tests-first`. One task may run its agents on different [runners](runners.md); the start dialog's **RUNNER** column starts on the task's runner (or `agent.default_runner`) and **MODEL** offers that runner's `models`.
- Full-stack tasks use the same branch in both repositories, with one or more agents per side.
- **Extra prompt per agent:** the start dialog has an **EXTRA PROMPT** column, and resuming (`R`) asks for one per agent. It is added after the agent's prompt and may use the [placeholders](#starting-prompts).
- An agent silent for `agent.lease_secs` (15 minutes) is marked stale and can be resumed or taken over.

## Reporting and review

- Agents report with `banai agent progress`, `log`, `decide`, `criterion` and `evidence`; see the [CLI reference](cli.md#agent-commands).
- Evidence is run by Banai itself (`banai agent evidence --run "cargo test"`); a failing check blocks submit.
- **Review needs every acceptance criterion met.** The last agent's submit, and a person's move to Review, are refused while a criterion is open.
- **Requesting changes** (`r`, or `banai reject`) sends feedback to earlier agents (keeping or restarting their conversation) or to new ones, now or later with `banai feedback <task> --run`.
- Every change by a person or an agent is recorded: `banai audit <task>`.
- Token usage and estimated cost per task: `banai usage`. Cached tokens are priced separately; see [Pricing](configuration.md#pricing).

## Watching agents

**Back to Banai from an agent:** press `ctrl-q`, or click **⏎ back to banai** at the
right of the agent's tmux status bar. It returns to the tmux session Banai runs
in, or detaches when Banai is not inside tmux. `ctrl-b d` still works. The key and
button act only in sessions Banai opened; elsewhere `ctrl-q` reaches the program
as usual.

**Several agents at once:**

- **Agents view:** mark them with `space`, then press `A`.
- **From a task:** pick **All side by side** when attaching.
- **CLI:** `banai attach <session>...` or `banai attach --task T-1`.

## Reopening a past agent

Any agent, in any state and any stage, after a reboot too:

- **List:** `banai agents` lists every agent ever started, including those whose terminal is gone.
- **Watch conversation (read-only):** `banai reopen <session> --watch` prints its conversation from the stored transcript. Nothing is started, written or created, and no tokens are used.
- **Resume conversation:** `banai reopen <session>` opens the agent in its own conversation (`claude --resume {conversation}`) in a new terminal so you can prompt it. The agent is not claimed and the task does not move; use `banai resume` to put it back to work on the task.
- **Missing folder:** if the agent's folder was removed, resuming is refused and only watch is offered. Banai never recreates the folder.

In the TUI (board, task detail and Agents view):

| Key | Action |
|---|---|
| `s` | **Start agent:** new agents on the task |
| `R` | **Resume conversation:** stopped or stale agents go back to work on the task with a prompt; finished agents (submitted, or the task is Done) continue in their own conversation. An agent still running in tmux is not restarted: a prompt is typed into its terminal and you are attached. The CLI equivalent is `banai resume T-1 [session] -p "prompt"`. |
| `W` | **Watch conversation:** read-only, from the stored transcript; marked agents (or a task's chosen agents) side by side; move, jump between turns, outline, search and filter it ([keys](tui.md#watching-a-conversation)) |
| `X` | **Stop agent:** one, or all running, working and stale ones |
| `A` | **Attach,** inside Banai ([keys](tui.md#agent-terminals)). On an agent whose terminal is gone it asks *Watch conversation* or *Resume conversation*. |

## Worktrees

- **One worktree per task branch** per repository, next to it: `~/src/plexor-api.feat-t-1-coupon-codes`.
- **The repository itself** stays on its own branch.
- **Agents on the same side** share the worktree.
- An existing worktree of the branch is reused, including the main checkout if it already has the branch.
- `banai task branch T-1 --worktree` creates the worktree without starting an agent.
- Banai never removes worktrees. After merging, use `wt remove` or `git worktree remove`.

Each project has a **Worktrunk** setting: `auto` (default), `on` or `off`. Set it
in the project form or with `banai project add|edit --worktrunk auto|on|off`;
`banai project show` tells you what `auto` resolves to on this machine.

| Setting | What Banai does |
|---|---|
| **on**, or **auto** with [`wt`](https://github.com/max-sixty/worktrunk) on `PATH` | Runs `wt switch <branch> --create --base <base> --no-cd --yes`: Worktrunk creates the worktree and runs its hooks. A failing hook stops the start. |
| **off**, or **auto** without `wt` | Creates the branch from the project's base branch and runs `git worktree add`. |

## Starting prompts

The first message a new agent receives comes from a template. Eight ship in
[`templates/`](../templates):

| Template | Use it for |
|---|---|
| `default` | General work |
| `plan-first` | A written plan before any code |
| `tests-first` | Test-driven work |
| `bugfix` | Reproducing and fixing a bug |
| `small-steps` | Small, reviewable commits with progress after each |
| `feature` | A new feature, criterion by criterion |
| `refactor` | Structure-only changes, tests green before and after |
| `review` | Reviewing a branch without changing code |

- **Pick one** in the **PROMPT** column of the start dialog, or on the CLI with `-a role:stack[:model]#<name>` per agent or `banai run --prompt <name>`.
- **List them** with `banai prompts`. The fallback is `agent.default_prompt`.
- **Add your own** as `~/.config/banai/templates/<name>.md`; a built-in name replaces that template. Short ones can go inline as `[prompts] name = "..."`, or press `n` in the prompts section of the configuration view.
- **Resumed agents** that keep their conversation get a fixed "carry on" prompt instead.

```markdown
You are {session} on {task} ({title}) in {project}, working in {workdir} on {branch}.
Read {brief}, run `banai agent claim {task}`, keep commits small and explain each one.
```

- **Placeholders:** `{session}`, `{task}`, `{title}`, `{project}`, `{branch}`, `{base}`, `{brief}`, `{workdir}`, `{role}`, `{stack}`. Other braces (JSON, code) are left alone; a misspelt placeholder is a config error.
- **Other agents:** `{agents}` lists every agent on the task as `@session-name`. `{@<role>-<be|fe>}` names one: `{@dev-fe}` becomes `@dev-feat-t-1-coupon-codes-fe`, and `{@qa-be-2}` is the second qa agent on the backend. In a standalone project the side can be left out (`{@dev}`, `{@qa-2}`); a side that is written is dropped there, so `{@dev-be}` names `dev-<branch>`.

```markdown
You are {session}. The team on {task}: {agents}.
Agree the API shape with {@dev-fe} before you write the endpoint.
```

## Teaching Claude Code the workflow

The optional `banai` skill teaches Claude Code agents how to report through Banai:

```sh
cp -r skills/banai ~/.claude/skills/banai
```

## tmux

- Agents always run in tmux; there is nothing to choose or configure.
- **Installed when missing:** the TUI, `banai run`, `banai resume` and `banai attach` check for tmux first. If it is missing, Banai installs it with the first package manager it finds (`brew`, `apt-get`, `dnf`, `yum`, `pacman`, `zypper` or `apk`, through `sudo` when not root), then carries on. If that fails, nothing starts and Banai prints how to install it by hand (exit status `6`). Agent commands (`banai agent ...`) never install anything.
- **Side by side:** attaching to several agents opens a `banai-view` session with one pane per agent. Detach one pane with the prefix twice (`ctrl-b ctrl-b d`).
- **Agents keep running** when the view closes or the next side-by-side attach replaces it.
