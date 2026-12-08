# Agents talk to Banai through the CLI, not MCP

Agents report progress, send messages, submit and give verdicts with `banai agent ...` shell commands, authenticated by a per-agent token in their environment. We chose this over running an MCP server per agent, even though Claude Code, Codex, opencode and Gemini support MCP, to keep one interface that works with every runner (including ones without MCP), that people can run by hand, and that needs no per-runner MCP setup. Both would call the same core services, so adding MCP later stays possible.

## Consequences

Runners ask permission for shell commands, so Banai pre-approves exactly the `banai agent` prefix for each agent at start (for Claude Code, `--allowedTools "Bash(banai agent:*)"`), without touching the person's global runner settings. The core still checks every command against the agent's token.
