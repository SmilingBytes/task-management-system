# Agent runners

A **runner** is the agent program banai starts inside tmux for each agent:
Claude Code, Codex, pi, omp, opencode, or any other CLI agent you configure. Each
agent of a task can use a different runner.

- **Start dialog** (`s`): every agent row has a **RUNNER** and a **MODEL**
  select. RUNNER starts on the task's runner (or `agent.default_runner`);
  MODEL lists the `models` of the chosen runner, `default` leaves the choice
  to the runner itself.
- **CLI**: `banai run T-1 -a dev:be@claude -a dev:fe:openai/gpt-5.2@pi`
  (`role:stack[:model][@runner][#prompt]`). `--runner` applies to agents that
  name none.
- **Config view** (`6`, runners section): one row per runner. `n` adds one,
  `enter` edits it, `d d` removes it. A built-in runner cannot be removed;
  removing it resets it to its defaults.

## Built-in runners

| Runner | Install | Model flag | Resume a conversation |
|--------|---------|------------|-----------------------|
| `claude` | `npm install -g @anthropic-ai/claude-code` | `--model` | yes (`--session-id` / `--resume`) |
| `pi` | `npm install -g --ignore-scripts @earendil-works/pi-coding-agent` | `--model` | yes (`--session-id`) |
| `omp` (oh-my-pi) | `curl -fsSL https://omp.sh/install \| sh` | `--model` | yes (own `--session-dir` per agent + `--continue`) |
| `codex` | `npm install -g @openai/codex` | `--model` | no: a resumed agent starts fresh |
| `opencode` | `npm install -g opencode-ai` | only in `opencode run` (rewrite) | no: a resumed agent starts fresh |

Only `claude` reports token usage on its own (`usage = "claude-transcript"`).
Agents on the other runners can report it with `banai agent usage`.

`banai config --default` prints every built-in runner with its full commands.

## Model names

A model chosen in the start dialog is put into the runner's `{model}`
placeholder. Each runner accepts its own kind of names, and pi, omp and
opencode only know the models of providers you have logged in to, so banai
ships no list for them (codex's depend on your OpenAI plan). Add the names you use to the runner's `models`
(config view → runner → `models`, comma separated) and they show up in the
MODEL select.

| Runner | List the models you can use | Name format | Example |
|--------|-----------------------------|-------------|---------|
| `claude` | `/model` inside Claude Code | alias or full id | `sonnet`, `opus`, `claude-opus-5-5` |
| `pi` | `pi --list-models` (`pi --list-models sonnet` filters) | `provider/id`, or a pattern; `:<thinking>` suffix allowed | `anthropic/claude-sonnet-4-5`, `openai/gpt-5.2:high` |
| `omp` | `omp models` (`omp models find <text>`, `omp models <provider>`) | fuzzy name, or `provider/id` for an exact one | `opus`, `openai/gpt-5.2` |
| `codex` | `/model` inside Codex | OpenAI model id | `gpt-5.2`, `gpt-5.2-codex` |
| `opencode` | `opencode models` | `provider/model` | `opencode-go/glm-5.3` |

opencode's interactive mode has no model flag: set its default model with
`"model": "provider/model"` in `opencode.json` (`~/.config/opencode/` or the
project). The `models` list of the `opencode` runner is then only used when it
rewrites task details (`[rewrite] runner = "opencode"`).

Log in to providers first, or the lists stay empty: `codex login`, `pi auth login <provider>`,
`omp login` (or `/login` inside omp), `opencode auth login`.

## Runner fields

| Field | Required | What it is |
|-------|----------|------------|
| `bin` | yes | Program looked up on PATH; missing ones show as "not installed" in the start dialog |
| `start` | yes | Command that starts a new agent |
| `resume` | no | Command that continues `{conversation}` with a new `{prompt}`; without it a resumed agent starts fresh |
| `reopen` | no | Command that opens a past `{conversation}` with no new prompt (`banai reopen`) |
| `print` | no | One-shot command printing the answer to `{prompt}`; needed to use the runner for `[rewrite]` |
| `models` | no | Models offered in the start dialog |
| `install_hint` | no | Shown when `bin` is missing |
| `usage`, `transcripts` | no | Token usage collection; only `claude-transcript` is known |

Placeholders: `{model}`, `{conversation}` (an id banai generates per agent),
`{session}` (the agent's session name), `{prompt}` (the starting prompt),
`{brief}` (path of the brief file), `{task}` (`T-<id>`), `{allow_read}`
(Claude Code settings JSON allowing reads of the agent's attached files, empty
without any; claude's `start` and `resume` pass it as `[--settings {allow_read}]`). Text in
`[square brackets]` is dropped when a placeholder inside it is empty, so
`[--model {model}]` disappears when no model is chosen.

## Adding another runner

In the config view press `n` on the runners section, or add it to
`~/.config/banai/config.toml`:

```toml
[runners.my-agent]
bin = "my-agent"
models = ["model-a", "model-b"]
start = "my-agent [--model {model}] {prompt}"          # interactive: keeps running in tmux
print = "my-agent --print [--model {model}] {prompt}"  # optional, for [rewrite]
install_hint = "how to install my-agent"
```

A runner can resume a conversation when its CLI either takes the
conversation id up front (`claude --session-id`, `pi --session-id`) or keeps
each agent's sessions apart: the `omp` runner stores every agent's sessions in
`~/.omp/banai/{conversation}` and resumes with `--continue`, which reopens the
newest session in that directory. Otherwise leave `resume` and `reopen` out
and a resumed agent starts fresh.
