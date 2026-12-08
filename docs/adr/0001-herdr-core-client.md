# Banai is a herdr-core client, built like herdr-app

herdr-core is a separate program, not a library: its crate is binary-only and unpublished, and the core draws nothing. Banai therefore talks to a running core through `hc connect` (JSON-RPC, framed streams) and draws terminals itself with libghostty-vt (ghostty-web in the browser), copying herdr-app's design: same core discovery, setup screen, compatibility check and shared `herdr.*` labels. This replaces tmux and makes herdr-core a required install.

## Considered Options

- Linking herdr-core as a crate: not possible (binary only, `publish = false`).
- Keeping tmux, or our own PTY layer: rejected; herdr-core already keeps terminals alive, reports status and works across Linux, macOS and Windows.
- Passing the raw stream to the outer terminal for attach: rejected so Banai's tab and status bars stay on screen and panes can be split.
