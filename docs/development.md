# Development

## Checks

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings
cargo test          # end-to-end tests need tmux and git
```

## Architecture

`domain` (rules) → `services` (use cases) → `infra` (SQLite, git, shell), with
`cli` and `tui` on top. All state lives in one SQLite file.

## Screenshots

The images in [`screenshots/`](screenshots) are rendered from the real UI, not
drawn by hand:

```sh
BANAI_SHOTS=/tmp/shots cargo test --lib shots -- --ignored
python3 docs/render_shots.py /tmp/shots docs/screenshots   # needs Pillow, fontTools and JetBrains Mono
```

[`banai TUI Design.html`](banai%20TUI%20Design.html) is the original design mock-up of the TUI.
