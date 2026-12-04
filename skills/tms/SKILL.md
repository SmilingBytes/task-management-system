---
name: tms
description: Work on tasks tracked in tms, the task manager shared by people and AI agents. Use when you are started with TMS_AGENT or TMS_TASK set, when asked to pick up, claim, continue, report on or submit a tms task (ids look like T-12), or when asked to create or organise tms projects and tasks from the command line.
---

# Working with tms

`tms` is a task board that people and agents share. People create tasks, start
agents and approve the result. Agents claim a task, work on its git branch,
report what they do and hand it over for review. Everything you report is kept
in an audit trail that the reviewer reads, so report what actually happened.

Three rules hold in every case:

1. **Never approve, merge or push.** Your last step is `tms agent submit`. A
   person reviews the branch and merges it.
2. **Work only on the task's branch, in your repository.** The brief names both.
3. **Evidence is run by tms, not described by you.** Use `--run` so the real
   output and exit status are recorded.

## If tms started you

`TMS_AGENT` (your session name) and `TMS_TASK` (the task id) are already set,
so every `tms agent` command works without `--as`. Start like this:

```sh
tms agent claim            # says you are here; uses TMS_TASK and TMS_AGENT
tms brief "$TMS_TASK"      # the task: goal, constraints, criteria, your repository, the branch
```

Read the brief completely before changing anything. If the task has feedback
from an earlier review, the brief shows it: address that first.

## If you are picking up work yourself

```sh
tms agent next                                   # tasks you could take, most urgent first
tms agent claim T-12 --role dev --stack be       # prints your session name
export TMS_AGENT='dev@feat/t-12-coupon-codes-be' # use the printed name from here on
tms brief T-12
```

`--stack` is `be` (backend repository) or `fe` (frontend repository). A
full-stack task has one agent per side, both on the same branch name, each in
its own repository. To continue a session you held before, claim with its
name instead: `tms agent claim T-12 --as '<session name>'`.

## While you work

```sh
tms agent progress 40 -m "model and migration done"    # 0-100, with what is finished
tms agent log "ran the migration against a copy of prod"
tms agent log "retry logic is untested" --level warn   # info | warn | error
tms agent decide "Store codes upper-case: lookups are case-insensitive and the index stays simple"
tms agent criterion 2                                  # acceptance criterion 2 is met
tms agent heartbeat                                    # only needed if you report nothing for a long time
```

- Report progress at real milestones, not on a timer. Any command above also
  counts as a heartbeat; a claim with no sign of life for 15 minutes is shown
  as stale and may be taken over.
- Record a decision whenever you choose between alternatives a reviewer might
  question. Say what you chose and why.
- Tick a criterion only when it is actually met. `--undo` unticks it.
- Commit on the task branch as you go. Do not push.

## Proving the work

```sh
tms agent evidence --kind test --title "unit tests" --run "cargo test"
tms agent evidence --kind command --title "lint" --run "cargo clippy -- -D warnings"
tms agent evidence --kind link --title "preview" --body "https://preview.example/123"
```

`--run` executes the command in the current directory and stores its output
and exit status; a failing run is recorded as failing. Fix the problem and
record a passing run before you submit. Without `--run` the evidence is marked
as self-reported (`--passed` or `--failed` say how it went); use that only for
things tms cannot run, such as a link or a file path. Kinds: `test`,
`command`, `file`, `link`, `note`.

At least one piece of evidence is required before submitting, and a failed
check blocks submitting until a passing run is recorded under the same
`--title`. After a review sends the task back, new evidence is required.

## Handing over

```sh
tms agent submit -m "Coupons can be redeemed at checkout; expired codes return 422. Not done: admin UI."
```

Say what changed, how it was verified and what is knowingly left out. The task
moves to Review once every agent on it has submitted. After that you no longer
hold the task: stop working.

If you cannot finish, give the task back with the reason instead of going quiet:

```sh
tms agent release -m "blocked: the payments sandbox needs credentials I do not have"
```

## Token usage

For Claude Code, tms reads usage from the session transcripts by itself; do
nothing. Other runners report it, including cached tokens:

```sh
tms agent usage --model <model-id> --input 1200 --output 300 --cache-read 45000 --cache-write 2000 --id <response-id>
```

## Exit status

| Status | Meaning | What to do |
|---|---|---|
| 0 | done | continue |
| 2 | bad input | fix the command; the message says what is wrong |
| 3 | not found | check the task id or session name |
| 4 | not allowed in the current state | read the message, e.g. attach evidence before submitting |
| 5 | claim conflict or claim lost | you do not hold the task: stop, then claim again if it is still yours |
| 6 | tmux or agent runner not installed (tms tries to install tmux itself first) | tell the person; the message has the install command |
| 1 | git, database or I/O failure | report the message; do not retry blindly |

Add `--json` to any command for machine-readable output; errors then arrive on
stderr as `{"error": {"code", "exit", "message"}}`.

## When a person asks you to manage tasks

These are the person's commands. Run them when asked, not on your own initiative.

```sh
tms project add shop --backend ~/src/shop-api --frontend ~/src/shop-web
tms task add "Coupon codes" -p shop --stack full-stack --type feature --priority high --ready \
    --goal "Customers can redeem a coupon at checkout" \
    --constraints "No change to the orders table" \
    -c "A valid code reduces the total" -c "An expired code is refused with a clear message" \
    --dod "Tests pass; reviewed"
tms task list --stage in-progress
tms task show T-12            # everything about one task
tms task move T-12 ready      # backlog | ready | in-progress | review
tms task block T-12 -m "waiting for the design"
tms run T-12 -a dev:be:opus -a ui:fe:sonnet   # start agents: role:side[:model]
tms agents                    # who is working on what
tms usage T-12                # tokens and estimated cost, cached tokens included
tms diff T-12                 # what the branch changes, straight from git
tms audit T-12                # the full history
```

`tms approve` and `tms reject` are the reviewer's decision. Do not run them
for work you or another agent produced unless the person explicitly tells you to.
