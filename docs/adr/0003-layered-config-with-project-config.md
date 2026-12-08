# Layered config with a committed project config and trusted commands

Settings, roles and templates come in three layers: built-in, global, and the project config (`.banai/` committed in the repository), so a cloned repository brings its own setup and teams can share it through git. A same-named role or template file replaces the lower one whole; `project.toml` merges key by key; every file carries a format version. Because a cloned repository could then run code on the person's machine, commands from a project config (hooks, before-hooks, evidence, runner commands) run only after the person approves them, and are asked about again when their content changes. Live state (tasks, agents, usage) never goes into the repository.

## Considered Options

- Global config only: simpler, but setups could not be shared or versioned with the code.
- Always trusting repository commands: rejected; opening a cloned repository must never run its code unasked.
