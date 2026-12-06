# Configuration

Banai works with no configuration. Write only what you want to change.

- **File:** `~/.config/banai/config.toml` (`$XDG_CONFIG_HOME/banai/config.toml`, or `$BANAI_CONFIG`), merged over the built-in defaults table by table.
- **Upgrading from tms:** on first start, banai moves `~/.config/tms` and `~/.local/share/tms` (with `tms.db`) to the `banai` names, and reads `TMS_*` variables as `BANAI_*`.
- **Inspect:** `banai config --default` prints every setting with comments; `banai config` prints what Banai actually uses. See also [`config.example.toml`](../config.example.toml).
- **Safe edits:** your comments and layout are kept, and a value that does not validate is refused without writing anything. Changes apply at once.
- **A broken file:** commands stop with the reason (exit status `2`); the TUI opens on the defaults and says why, so you can fix it there.

## In the TUI

![The configuration view, grouped by category](screenshots/config.png)

Press `5` for the configuration view. Settings are grouped as ui, agent,
rewrite, runners, prompts, keys, time, icons, pricing and file.

| Keys | Action |
|---|---|
| `/` | Search, fuzzy: `tmzn` finds `time.timezone` |
| `f` | Show one category, or only the settings you changed |
| `esc` | Clear search and filter |
| `h`, `l` | Previous, next category |
| `enter` | Edit a setting, a template or the whole file (`ctrl-e` opens `$EDITOR`) |
| `n` | Add a template, runner or pricing model |
| `d d` | Remove a runner or pricing model |

- **Runners:** one row per runner. `enter` edits it, `n` adds one and `d d` removes one; a built-in runner goes back to its defaults instead.
- **Icons:** a grid of every icon.
- **Pricing:** a table, one row per model, with a bar comparing input + output prices. Faint prices are unset and follow their fallback. `enter` edits all of a model's prices in one form, `n` adds a model and `d d` removes one; a built-in model goes back to its default prices.

## From the shell

```sh
banai config set time.timezone Europe/Berlin
banai config get keys.quit
banai config set pricing."my-model".input 3
banai config set keys.quit "ctrl-c, Z Z"          # lists are comma separated
banai config set prompts.hotfix "$(cat hotfix.md)" # a starting prompt template
banai config set keys.quit ""                      # back to the default
```

## Settings

| Table | Key | Default | Meaning |
|---|---|---|---|
| `[ui]` | `theme` | `tokyo-night` | `tokyo-night`, `tokyo-night-storm`, `tokyo-night-day`, `catppuccin-mocha`, `gruvbox-dark`, or your own |
| | `icons` | `auto` | `auto`, `nerd`, `unicode` or `ascii`. `auto` asks once whether Nerd Font glyphs render and remembers the answer. |
| | `refresh_ms` | `1000` | How often the TUI checks for changes made by agents, in ms (at least 100) |
| | `usages` | `today` | Time range of the footer's token and cost total: `all`, `today`, or a length back from now such as `1h`, `12h`, `24h`, `30d`, `90m`, `2w`. `U` in the TUI picks one and saves it here |
| | `attach_view` | `fullscreen` | How attached agent terminals open: `fullscreen` or `boxed` in a window. `M` (`alt-M` in terminals) switches it there |
| | `resume_view` | `fullscreen` | The same for resumed agents and resumed conversations |
| | `watch_view` | `fullscreen` | The same for watched conversations |
| | `shell_view` | `fullscreen` | The same for task shells (`t`) |
| `[agent]` | `lease_secs` | `900` | An agent without a heartbeat this long is stale and may be resumed or taken over |
| | `require_evidence` | `true` | Agents must attach evidence before they submit |
| | `default_role` | `dev` | Role of a newly started agent |
| | `default_runner` | `claude` | Runner of a newly started agent |
| | `default_prompt` | `default` | Starting prompt of a newly started agent |
| `[rewrite]` | `runner`, `model`, `template` | `claude`, `sonnet`, `default` | The [task writing agent](#task-writing-agent) |
| `[rewrite.templates]` | `<name>` | default, bugfix, refactor, research | What that agent is asked; see [Rewrite templates](#rewrite-templates) |
| `[time]` | `date_format`, `time_format`, `timezone` | `%Y-%m-%d`, `24h`, `UTC` | [Date and time](#date-and-time) |
| `[keys]` | `<action>` | | [Key bindings](#keys) |
| `[icons]` | `<name>` | | Icon overrides; `banai config --icons` lists the names |
| `[runners.<name>]` | | claude, codex, pi, omp, opencode | Agent programs; see [Agent runners](runners.md) |
| `[prompts]` | `<name>` | | Inline [starting prompts](agents.md#starting-prompts) |
| `[pricing."<model>"]` | | Anthropic models | [Pricing](#pricing) |
| `[themes.<name>]` | | five built-in themes | [Themes](#themes) |

### Task writing agent

The agent behind **Rewrite task details** in the new-task form (see
[Writing tasks with AI](tui.md#writing-tasks-with-ai)). It runs the runner's
`print` command once and reads the task from its output.

```toml
[rewrite]
runner = "claude"   # any entry of [runners] with a `print` command (all built-ins have one)
model = "haiku"     # empty: the runner's own default (built-in default: sonnet)
template = "bugfix" # the template the new-task form starts on (built-in default: default)
```

#### Rewrite templates

A rewrite template is the whole prompt the agent gets; `{request}` is what you
wrote in the form. Four are built in: `default`, `bugfix`, `refactor` and
`research`. The new-task form offers all of them plus your own, with
`rewrite.template` chosen to begin with.

```toml
[rewrite.templates]
terse = """
Turn the request into a task brief with the sections # Title, # Goal, # Description,
# Constraints, # Definition of Done and # Acceptance Criteria. Three bullets each at most.

{request}
"""
```

- **Add, edit, remove:** in the configuration view (`5`), on a row of the
  rewrite category: `n` adds a template, `enter` edits the selected one, `d d`
  removes it. Or `banai config set rewrite.templates.<name> "<text>"`; an empty
  text removes it.
- **Default:** set `rewrite.template`. The template it names cannot be removed.
- **Built-ins:** editing one writes your version to the file under the same
  name; removing that brings the built-in back. `banai config --default` shows their text.
- Every template must contain `{request}` and ask for the six sections, or
  the agent's answer is refused and no task is created.
- A `prompt` set under `[rewrite]` by an earlier version is read as the `default` template.

### Date and time

Times are stored in UTC. `[time]` only changes how they are shown, on every
screen and in briefs, audit output and errors.

```toml
[time]
date_format = "%d/%m/%Y"     # strftime: %Y-%m-%d (default), %m/%d/%Y, %d %b %Y
time_format = "12h"          # 24h (default) | 12h
timezone = "Europe/Berlin"   # any IANA zone; daylight saving is followed. Default UTC
```

### Keys

Every action can be rebound, key sequences included. Keys look like `j`, `G`,
`ctrl-d`, `enter`, `space` or `g g` (a sequence); an empty list unbinds.
`banai config --keys` lists every action with its current keys.

`leader` (default `,`) opens the leader menu: the commands that work in the
current view, each with its key and help text.

```toml
[keys]
leader = ["\\"]
quit = ["ctrl-c", "Z Z"]
start-agents = ["s", "f5"]
```

### Pricing

US dollars per million tokens, used to estimate cost from token counts. Costs
are estimates, not your invoice.

- A key ending in `*` matches every model id that starts with it. A model without an entry shows tokens but no cost.
- `cache_write` is the 5-minute cache write price, `cache_write_1h` the 1-hour one, `cache_read` the cache read price.
- `context_window` (tokens, default 200000) is what the agents' context percentage is measured against. Match the window the runner uses.

```toml
[pricing."my-local-model*"]
input = 0.0
output = 0.0
cache_read = 0.0
```

### Themes

Colours are `"#rrggbb"`. A theme may name a `base` and override a few colours.
Files in `~/.config/banai/themes/<name>.toml` are loaded as themes too. `ctrl-t`
cycles themes in the TUI.

```toml
[themes.mine]
base = "tokyo-night"
accent = "#ff9e64"
```

## Mouse

`ui.mouse` sets how much the TUI uses the mouse:

| Value | What the mouse does |
|---|---|
| `auto` (default) | Clicks, the wheel, drag to copy, and every key cap is a button: in agent terminals, shells and watch mode too, so `ctrl-q detach`, `alt-z zoom`, `alt-W watch` and the rest can be clicked |
| `on` | All of `auto`, and in agent terminals, shells and the watch view a click focuses a pane, the wheel scrolls the pane under it (up on a live terminal opens watch mode there to scroll back) |
| `off` | No mouse: the terminal's own selection works, and real tmux terminals leave the mouse alone too |

## Backdrop

Popups, menus, help, forms and boxed agent, watch and shell views sit over
the screen behind them, which shows through `ui.backdrop_color` (`#rrggbb`,
default `#000000`) at `ui.backdrop_opacity` (0 see-through to 100 solid,
default 60). `ui.backdrop_effect` sets how:

| Value | The screen behind |
|---|---|
| `tint` | Text and colours darkened toward the backdrop colour |
| `fade` | Background kept, text greyed to the theme's faint colour |
| `frost` (default) | Tinted toward the backdrop colour, text dissolved into soft shapes, like frosted glass |

```toml
[ui]
backdrop_effect = "frost"
backdrop_color = "#1a1b26"
backdrop_opacity = 75
```

## Example

```toml
[ui]
theme = "catppuccin-mocha"
icons = "nerd"
mouse = "on"

[agent]
default_runner = "claude"
default_role = "dev"
default_prompt = "tests-first"
require_evidence = true     # agents must attach passing evidence before submit
lease_secs = 900            # silent this long = stale

[prompts]                   # an inline starting prompt
review-ready = "You are {session} on {task}. Read {brief}, run `banai agent claim {task}`, and submit only with passing tests."
```
