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

## Terminal interface

```sh
atalaya tui
```

Press `ctrl-b` to leave the terminal and give commands: `j`/`k` select, Enter
opens, `v`/`s` split, `n` new tab, `c` new space, `/` search, `:` palette, `?`
lists everything, `q` quits (terminals keep running). The mouse also works.

## Agent states

`working`, `waiting`, `blocked` (it asks you something), `attention` (finished
while you were not looking) and `exited`. They are guessed from the screen.
Hooks are exact; for Claude Code, in `~/.claude/settings.json`:

```json
{
  "hooks": {
    "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": "atalaya agent hook working" }] }],
    "PreToolUse": [{ "hooks": [{ "type": "command", "command": "atalaya agent hook working" }] }],
    "PermissionRequest": [{ "hooks": [{ "type": "command", "command": "atalaya agent hook blocked" }] }],
    "Stop": [{ "hooks": [{ "type": "command", "command": "atalaya agent hook attention" }] }]
  }
}
```

The command does nothing outside an Atalaya tab.

## Preparing a space

A `.worktreeinclude` file in the repository lists local files to copy into new
spaces (`*` is allowed inside a path segment):

```
.env*
config/local
```

Entries cannot leave the repository, symlinks are not followed and existing
files are not overwritten. Keep these files in `.gitignore`: an untracked file
counts as uncommitted work and blocks removal.

`atalaya.toml` in the repository may declare a setup command:

```toml
[setup]
install = ["pnpm", "install"]
```

It does **not** run until you approve it with `atalaya repo trust <repo>`, and
approval lapses when the file changes. Trusting it means running that command
on whatever a branch contains, including its install scripts.

## Pull requests and cleanup

Atalaya uses your [`gh`](https://cli.github.com) session and stores no token.

```sh
atalaya ws pr project/feature-login
atalaya ws clean --dry-run
atalaya ws clean
```

A space is removed only when its pull request was merged into the default
branch and there are no uncommitted changes, no commits beyond the merged one,
no other open pull request, no running agent or process and no recent activity.
Anything unknown keeps it. The branch is never deleted. Ignored files inside a
removed space are deleted with it, so cleanup keeps spaces holding ignored
files that are not plain copies from the main work tree (ignored directories
always count), unless
`cleanup.delete_ignored = true`. Atalaya cannot see editors or other programs
outside its terminals.

## Desktop app

The desktop app is a second client of the same daemon, built with
[Tauri](https://tauri.app). It needs Node.js for the terminal component and, on
Linux, the WebKitGTK development packages.

```sh
cd crates/atalaya-gui && npm ci --ignore-scripts && cd ../..
cargo build --release -p atalaya-daemon -p atalaya-cli -p atalaya-gui
./target/release/atalaya-gui
```

`atalayad` must sit next to the app, as it does in `target/release`.

It manages repositories and spaces, shows terminals and agent states, the diff
of a space with comments sent to its agent, pull request checks, cleanup and
settings. It loads no remote content, and it cannot run commands of its own
choosing: trusting a repository setup command stays in the CLI.

See the [user guide](docs/guide.md), the [threat model](docs/threat-model.md)
and [measurements](docs/performance.md).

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

[cleanup]
automatic = false     # remove merged spaces on a schedule
interval_minutes = 30
idle_minutes = 60
delete_ignored = false

[keys]             # action = key, e.g. ctrl-a, alt-x, enter, Q
prefix = "ctrl-a"
quit = "Q"
```

`ATALAYA_HOME` relocates configuration and data, which is handy for trying
Atalaya without touching your setup.

## Layout

| Crate | Content |
| --- | --- |
| `atalaya-core` | Model, configuration, state, git, protocol and client. No UI |
| `atalaya-daemon` | Terminals and API server |
| `atalaya-tui` | Terminal interface |
| `atalaya-cli` | `atalaya`, `ata` and `atalayad` binaries |

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. Unless you state otherwise, any
contribution you submit is dual licensed the same way.
