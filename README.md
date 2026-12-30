# Atalaya

Lightweight orchestrator for coding agents working in parallel git worktrees.
A small Rust daemon owns the terminals; the command line, the terminal UI and
the desktop app are clients of the same local API.

Supported agents: Claude Code, GPT/Codex and Gemini (including Antigravity
`agy`). macOS, Linux and Windows.

## Build

```sh
cargo build --release
```

Binaries land in `target/release/`: `atalaya` (alias `ata`) and `atalayad`.
Keep them in the same directory: the CLI only starts the daemon found next to
itself.

## Use

```sh
atalaya repo add ~/code/project
atalaya ws create project feature/login --agent claude
atalaya ps
atalaya tab read 1
atalaya tab send 1 "run the tests" --enter
atalaya ws rm project/feature-login --close-tabs
atalaya daemon stop
```

Add `--json` to any command for scripts and agents.

## Configuration

`atalaya.toml` in the configuration directory (`~/.config/atalaya`, or
`%APPDATA%\atalaya` on Windows). Everything is optional:

```toml
worktrees_dir = "/absolute/path"

[terminal]
scrollback_lines = 1000
shell = ["/bin/zsh"]

[agents.claude]
command = ["claude", "--remote-control"]

[restore]
shells = true
agents = false   # agents only restart if you say so
```

`ATALAYA_HOME` relocates configuration and data, which is handy for trying
Atalaya without touching your setup.

## Layout

| Crate | Content |
| --- | --- |
| `atalaya-core` | Model, configuration, state, git, protocol and client. No UI |
| `atalaya-daemon` | Terminals and API server |
| `atalaya-cli` | `atalaya`, `ata` and `atalayad` binaries |

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. Unless you state otherwise, any
contribution you submit is dual licensed the same way.
