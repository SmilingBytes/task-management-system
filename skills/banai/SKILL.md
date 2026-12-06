---
name: banai
description: Create, start, update and manage tasks with banai, the task board shared by people and AI agents (task ids look like T-12).
disable-model-invocation: true
---

# Working with banai

`banai` is a task board for people and agents. People create tasks, start agents
and approve the result. Agents claim a task, work on its git branch, report
what they do and submit it for review. Every report lands in an audit trail
the reviewer reads, so report what actually happened.

Rules:

1. **Never approve, merge or push.** An agent's last step is `banai agent submit`.
2. **Work only on the task's branch, in the repository the brief names.**
3. **Evidence is run by banai** (`--run`), not described by you.

Add `--json` to any command for machine-readable output.

## Create a task

A task needs a title and a project (`-p`). Everything else is optional but
gives the agent its brief:

```sh
banai project list                       # existing projects
banai project add shop --backend ~/src/shop-api --frontend ~/src/shop-web   # only if missing
banai task add "Coupon codes" -p shop --type feature --stack full-stack --priority high --ready \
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
banai run T-12 -a dev:be:opus -a ui:fe:sonnet   # role:stack[:model][@runner][#prompt]
banai prompts                                   # starting prompts for #prompt
banai resume T-12                               # restart stopped agents
```

An agent started by banai has `BANAI_AGENT` and `BANAI_TASK` set, so `--as` and the
task id can be left out:

```sh
banai agent claim                 # or: banai agent claim T-12 --role dev --stack be
banai brief "$BANAI_TASK"           # goal, criteria, repository, branch, review feedback
```

Picking work yourself: `banai agent next` lists tasks, most urgent first. After
`banai agent claim T-12 --role dev --stack be`, export the printed session name
as `BANAI_AGENT`. `--stack` is `be` or `fe`; a full-stack task has one agent per side.

## Update a task while working (agent)

```sh
banai agent progress 40 -m "model and migration done"     # 0-100, at real milestones
banai agent log "ran the migration on a copy" --level warn  # info | warn | error
banai agent decide "Chose X over Y because Z"             # choices a reviewer may question
banai agent criterion 2                                   # criterion 2 met (--undo unticks)
banai agent evidence --kind test --title "unit tests" --run "cargo test"
banai agent submit -m "What changed, how verified, what is left out"
banai agent release -m "Why I cannot finish"              # instead of going quiet
```

- Any report counts as a heartbeat; 15 minutes of silence marks the claim stale.
- Evidence kinds: test, command, file, link, note. Without `--run` it is
  self-reported (`--body`, `--passed`/`--failed`); use that only for links or files.
- Submit needs at least one evidence, and a failed check needs a passing run
  under the same `--title`. After submit you no longer hold the task: stop.
- Claude Code token usage is read automatically; other runners report it with
  `banai agent usage --model <id> --input N --output N --cache-read N --cache-write N`.

## Update a task's details (person)

```sh
banai task edit T-12 --priority urgent --goal "..."   # same fields as task add, plus --title
banai task criterion add T-12 "New criterion"         # also: rm | check | uncheck T-12 <n>
banai task note T-12 "Design approved"
banai task progress T-12 60
```

## Manage tasks

```sh
banai task list --stage in-progress -p shop   # also --stack, --search, --all (archived)
banai task show T-12                          # criteria, agents, evidence, notes
banai task move T-12 ready                    # backlog | ready | in-progress | review
banai task block T-12 -m "waiting for design" # banai task unblock T-12
banai task archive T-12                       # banai task restore T-12
banai agents                                  # who is working on what
banai diff T-12 · banai audit T-12 · banai usage T-12
```

`banai approve T-12` and `banai reject T-12 -m "..."` are the reviewer's decision;
run them only when the person explicitly asks.

## Exit status

0 ok · 1 git/database/I/O failure (report it) · 2 bad input (fix the command) ·
3 not found · 4 not allowed in this state (read the message) · 5 claim lost
(stop; claim again if it is still yours) · 6 tmux or runner missing (tell the person).
