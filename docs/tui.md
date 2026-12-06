# Terminal UI

Run `banai` to open the board.

- **Colour marks state, not decoration:** only the stage dot, progress bar and agent state are coloured.
- **One accent border:** the selected card is the only highlighted one.
- **Cards say what is going on:** running agents, `ready to start`, `paused`, criteria met, or why a task is blocked.

## Views

| Key | View |
|---|---|
| `1` | Tasks, as a board (Backlog, Ready, In progress, Review and Done columns) or a list (every task in a table); `v` or a click on `board` / `list` in the tab row switches |
| `2` | Review queue |
| `3` | Agents: filter, sort and group every agent session |
| `4` | Projects |
| `5` | Configuration; see [Configuration](configuration.md#in-the-tui) |

![The board: tasks in every stage, with running, paused and blocked work](screenshots/board.png)

| Task detail | Start agents |
|---|---|
| ![Task detail](screenshots/detail.png) | ![Start agents dialog](screenshots/start.png) |

| Review | Agents |
|---|---|
| ![Review queue](screenshots/review.png) | ![Agents view](screenshots/agents.png) |

| List | Project settings |
|---|---|
| ![Task list](screenshots/list.png) | ![Project settings](screenshots/project.png) |

## Keys

| Keys | Action |
|---|---|
| `1`–`5`, `v` | Views; switch board and list |
| `h j k l`, `g g`, `G`, `ctrl-d`, `ctrl-u` | Move, first, last, half page |
| `enter`, `esc` | Open, back |
| `n`, `e`, `d d` | New, edit, archive |
| `N`, `C` | Follow-up task, duplicate task |
| `>`, `<`, `m`, `b` | Next stage, previous stage, move to a stage, block or unblock |
| `c`, `space` | Add a criterion, tick a criterion |
| `s`, `R`, `W`, `X`, `A`, `F` | Start agent, resume conversation, watch conversation (read-only), stop agent, attach, follow the log |
| `a`, `r`, `D` | Approve, request changes, diff |
| `y y`, `y b`, `o`, `t` | Copy task id, copy branch, open link, shell in the worktree |
| `/`, `f`, `S`, `p` | Search, filter, sort, project |
| `space` | Agents view: mark an agent |
| `enter` | Agents view and a task's Agent tab: open the selected agent (watch, attach, stop or resume; the Agents view also offers its task) |
| `ctrl-e`, `ctrl-s` | In forms: open `$EDITOR`, save |
| `,`, `:`, `?` | Leader menu, command palette, help |
| `ctrl-t`, `ctrl-r`, `ctrl-c` | Next theme, reload, quit |
| `U` | Time range of the footer's token and cost total |

Press `,` (the leader key) in any view for a menu of the commands that work
there, each with its key and a description of what it does in that view. The
view's own commands come first; search, filter and sort next; going to
another view and the general keys last. Press a listed key, or move with
`j`/`k` or the arrows and press `enter`; `h`/`l` jump to the previous or next
group. `esc`, `q` or `,` again closes it. Rebind it with `leader = ["\\"]`
under [`[keys]`](configuration.md#keys).

The footer's right end shows tokens used and their estimated cost. Press `U`
(or click the total) to pick the time range it covers: all time, last hour,
12 hours, 24 hours, today, 30 days, or a custom length such as `90m`, `3d` or
`2w`. The choice is saved as [`ui.usages`](configuration.md) and shown
before the total, e.g. `24h · 1.2M tokens`.

### Watching a conversation

On a task with several agents, `W` lists them all marked: `space` leaves one out or puts it back, and `enter` opens the marked ones in one window, each in its own pane, two to a row: a third pane sits below the first, a fourth below the second. In the Agents view, `W` opens the agents marked with `space` side by side straight away. `W` opens an agent's conversation read-only, at its latest turn, and, while the agent is starting or working, keeps it up to date (`● live` in the title): at the last line the view follows new turns, elsewhere it stays put. A submitted, released or stopped agent's conversation opens paused, and live refresh turns itself off when the agent submits, gives the task back or is stopped, after its last words are shown. Only what the agent appended is read on each refresh, and only the lines on screen are drawn, so long conversations stay quick. Prompts,
the agent's messages, its turn summaries, tool calls, thinking and tool output
each have their own mark and colour. Tool calls, thinking and tool output start hidden. Prompts, messages and summaries are rendered as Markdown (headings, lists, emphasis, code blocks, tables, links), and each prompt sits in a padded box with a faded accent background and rounded corners.

| Keys | Action |
|---|---|
| `j`, `k`, `g g`, `G`, `ctrl-d`, `ctrl-u` | Move the cursor a line, to the first or last line, half a page |
| `h`, `l` | Previous or next turn: where the user's prompt or the agent's reply begins |
| `L` | Live refresh on or off |
| `tab`, `shift-tab` | Side by side: focus the next or previous conversation; keys act on the focused one |
| `z` | Side by side: the focused conversation alone, or back to all |
| `M` | Fill the whole screen, or back to the window (the default) |
| `x` | Show or hide tool calls, thinking and tool output (long output shows its first lines) |
| `T` | Outline of prompts, tool calls and summaries; `enter` jumps to one |
| `/` | Search, ignoring case; lists the matches, then `n`/`N` go to the next or previous one |
| `f` | Filter: the kinds shown are marked; `space` or `x` marks or unmarks one (or *Only matches*), `enter` applies, `esc` leaves it as it was |
| `,` | Leader menu, also from the outline, the matches and the filter |
| `esc` | Close |

### Agent terminals and shells

Attach (`A`), resume (`R`) and *Resume conversation* open running agents'
terminals inside Banai, and `t` opens a shell per side of the task (backend and
frontend side by side on a full-stack task) in the folders where its branch is
checked out. Each shell runs in its own tmux session (`shell-T-1-be`):
`ctrl-q` detaches from it, and `t` later, even hours later, finds the same
shell as you left it. All of them open in the same frame as the watch view: fullscreen by default
(`ui.attach_view`, `ui.resume_view`, `ui.watch_view` and `ui.shell_view` pick
`boxed` instead), two to a row. Everything you type goes to the focused terminal, `esc` included.
The view's own keys are `alt` with the watch view's key:

| Keys | Action |
|---|---|
| `alt-tab`, `alt-shift-tab`, `alt-h/j/k/l` | Focus the next, previous, left, below, above or right terminal |
| `alt-z` | The focused terminal alone, or back to all |
| `alt-M` | Fill the whole screen, or back to the window |
| `alt-,` | Leader menu |
| `alt-W` | Watch mode: the agents' conversations in the watch view, to scroll back and search; `W` or `esc` there goes back to the terminals (shells have no conversation). Fullscreen or boxed stays as it was |
| `alt-A` | Open the focused agent in a real tmux terminal (`ctrl-q` there comes back) |
| `ctrl-q` | Detach, back to Banai; the agents and shells keep running |

Each open terminal has a tmux control-mode client (`tmux -C`): tmux says when the pane writes, and only then does Banai read the screen; typing and sizing go over the same connection, so an idle terminal costs nothing and no process starts per keypress. A terminal whose client cannot start is read with one tmux call for all such panes, ten times a second while they change and once a second when quiet. Banai sizes each tmux window
to the pane; the window gets its own size back when you leave.

Press `?` in any view for the full list, or run `banai config --keys`. Every key
can be [rebound](configuration.md#keys).

## Writing tasks with AI

![The new-task form with Rewrite task details on: one free-text field instead of the title and five sections](screenshots/rewrite.png)

The new-task form opens with **Rewrite task details** on. Instead of the title
and the five section fields, it shows a single field for the task in your own
words.

1. Write the task naturally, or press `ctrl-e` to write it in `$EDITOR`.
   **Rewrite template** below it picks what the agent is asked: `default`, `bugfix`, `refactor`, `research` or one of [your own](configuration.md#rewrite-templates). It shows only while rewriting is on.
2. Press `enter`. Banai runs the configured agent once and creates the task from its answer:
   - a **title** of at most 24 characters, short like a branch name, so it fits a board card;
   - **Goal**, **Description**, **Constraints**, **Definition of Done** and **Acceptance Criteria**, written concisely for a coding agent.
3. If the agent fails or leaves out a section, nothing is created and your text stays in the form with the reason. Repeated key presses while the agent runs never create a second task.

**Attach files** (optional): press `enter` or click it to open the file
chooser (zenity, or kdialog) and pick one or more files. Each pick adds to the
list; `backspace` removes the last file, `ctrl-u` all of them. Without a
desktop (on a server, over ssh), press `ctrl-e` instead: the list opens in
`$EDITOR`, one path per line, and is checked when you save. Any format but
`.exe` and `.deb`. The agent reads the files while it writes the task.

In the start-agents dialog, **Attach files** is off by default. Switch it on
and each agent row gets a files column, filled the same way; that agent's first
prompt lists them (by path), whatever prompt it starts with, even an empty one.
A Claude agent may also read those files, and only those, without asking
permission; writing to them still asks. A resumed agent keeps both the list
and the access. Other runners keep their own rules.

Switch it off to fill the fields yourself, then save with `ctrl-s`. Duplicates
and follow-ups open with it off, since their fields are already filled.

The agent, model and prompt are [settings](configuration.md#task-writing-agent).
By default it runs `claude -p --model sonnet`.

## Mouse and layout

- **Mouse:** click to select, click again to open. Tabs, footer hints and dialog buttons are clickable; the wheel scrolls.
- **Copy:** drag to select text and it is copied to the clipboard (OSC 52). Hold shift for your terminal's own selection.
- **Markdown:** descriptions, goals, notes and agent summaries render headings, lists, task lists, code blocks, tables, quotes and links.
- **Small terminals:** below about 110 columns the board shows three stages and follows the focus; below about 70, one stage with a strip of all five.
- **Date and time** follow your [date format, clock and timezone](configuration.md#date-and-time) on every screen.
