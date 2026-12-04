---
name: tms
description: Create, start, update and manage tasks with tms, the task board shared by people and AI agents (task ids look like T-12).
disable-model-invocation: true
---

# Working with tms

`tms` is a task board for people and agents. People create tasks, start agents
and approve the result. Agents claim a task, work on its git branch, report
what they do and submit it for review. Every report lands in an audit trail
the reviewer reads, so report what actually happened.

Rules:

1. **Never approve, merge or push.** An agent's last step is `tms agent submit`.
2. **Work only on the task's branch, in the repository the brief names.**
3. **Evidence is run by tms** (`--run`), not described by you.

Add `--json` to any command for machine-readable output.

## Create a task

A task needs a title and a project (`-p`). Everything else is optional but
gives the agent its brief:

```sh
tms project list                       # existing projects
tms project add shop --backend ~/src/shop-api --frontend ~/src/shop-web   # only if missing
tms task add "Coupon codes" -p shop --type feature --stack full-stack --priority high --ready \
    --goal "Customers can redeem a coupon at checkout" \
    -d "Longer description" --constraints "No change to the orders table" \
    -c "A valid code reduces the total" -c "An expired code is refused" \
    --dod "Tests pass; reviewed"
```

- `--type`: feature, fix, hotfix, refactor, chore, docs, test, perf.
- `--stack`: backend, frontend, full-stack. `--priority`: low, normal, high, urgent.
- `-c` is repeatable (one per acceptance criterion). `--ready` creates it in
  Ready instead of Backlog. `--branch` overrides the default `<type>/t-<id>-<slug>`.

## Start work on a task

A person starts agents in tmux (task in Ready or In progress, not blocked or archived):

```sh
tms run T-12 -a dev:be:opus -a ui:fe:sonnet   # role:stack[:model][@runner][#prompt]
tms prompts                                   # starting prompts for #prompt
tms resume T-12                               # restart stopped agents
```

An agent started by tms has `TMS_AGENT` and `TMS_TASK` set, so `--as` and the
task id can be left out:

```sh
tms agent claim                 # or: tms agent claim T-12 --role dev --stack be
tms brief "$TMS_TASK"           # goal, criteria, repository, branch, review feedback
```

Picking work yourself: `tms agent next` lists tasks, most urgent first. After
`tms agent claim T-12 --role dev --stack be`, export the printed session name
as `TMS_AGENT`. `--stack` is `be` or `fe`; a full-stack task has one agent per side.

## Update a task while working (agent)

```sh
tms agent progress 40 -m "model and migration done"     # 0-100, at real milestones
tms agent log "ran the migration on a copy" --level warn  # info | warn | error
tms agent decide "Chose X over Y because Z"             # choices a reviewer may question
tms agent criterion 2                                   # criterion 2 met (--undo unticks)
tms agent evidence --kind test --title "unit tests" --run "cargo test"
tms agent submit -m "What changed, how verified, what is left out"
tms agent release -m "Why I cannot finish"              # instead of going quiet
```

- Any report counts as a heartbeat; 15 minutes of silence marks the claim stale.
- Evidence kinds: test, command, file, link, note. Without `--run` it is
  self-reported (`--body`, `--passed`/`--failed`); use that only for links or files.
- Submit needs at least one evidence, and a failed check needs a passing run
  under the same `--title`. After submit you no longer hold the task: stop.
- Claude Code token usage is read automatically; other runners report it with
  `tms agent usage --model <id> --input N --output N --cache-read N --cache-write N`.

## Update a task's details (person)

```sh
tms task edit T-12 --priority urgent --goal "..."   # same fields as task add, plus --title
tms task criterion add T-12 "New criterion"         # also: rm | check | uncheck T-12 <n>
tms task note T-12 "Design approved"
tms task progress T-12 60
```

## Manage tasks

```sh
tms task list --stage in-progress -p shop   # also --stack, --search, --all (archived)
tms task show T-12                          # criteria, agents, evidence, notes
tms task move T-12 ready                    # backlog | ready | in-progress | review
tms task block T-12 -m "waiting for design" # tms task unblock T-12
tms task archive T-12                       # tms task restore T-12
tms agents                                  # who is working on what
tms diff T-12 · tms audit T-12 · tms usage T-12
```

`tms approve T-12` and `tms reject T-12 -m "..."` are the reviewer's decision;
run them only when the person explicitly asks.

## Exit status

0 ok · 1 git/database/I/O failure (report it) · 2 bad input (fix the command) ·
3 not found · 4 not allowed in this state (read the message) · 5 claim lost
(stop; claim again if it is still yours) · 6 tmux or runner missing (tell the person).
