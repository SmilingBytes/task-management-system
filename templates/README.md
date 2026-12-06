# Starting prompt templates

Each `<name>.md` here is a starting prompt: the first message a newly started
agent receives. They are built into banai; pick one in the start dialog
(**starting prompt**) or with `banai run <task> --prompt <name>`.
`banai prompts` lists every template with its text.

Add your own, or override one of these by name, in
`~/.config/banai/templates/<name>.md`. `agent.default_prompt` in the config
names the one used when none is picked.

Placeholders, inserted as is: `{session}` `{task}` `{title}` `{project}`
`{branch}` `{base}` `{brief}` `{workdir}` `{role}` `{stack}`.
Other braces (JSON, code) are left alone; a misspelt name is a config error.
