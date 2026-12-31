# User guide

## Install

Requirements: Rust 1.90+, git, and optionally `gh` for pull requests.

```sh
cargo build --release
```

Put `atalaya` and `atalayad` in the same directory of your `PATH`. The desktop
app is described in the [README](../README.md#desktop-app).

## First session

```sh
cd ~/code/project
atalaya repo add
atalaya ws create project feature/login --agent claude
atalaya tui
```

The daemon starts by itself and keeps tabs running after you close the
interface. `atalaya daemon stop` ends every terminal.

## Sending work to an agent

```sh
atalaya templates
atalaya tab prompt 3 "login fails with an empty password" --template bugfix
```

Add your own in `atalaya.toml` in the Atalaya home directory:

```toml
[templates]
docs = "Document {task}. Keep it short."
```

Prompts go only to agent tabs, and not while the agent is asking for
permission.

## Notifications

You are told when an agent needs an answer, or finishes while nobody is looking
at its tab. macOS uses the system notification; Linux needs `notify-send`.
Windows has no built-in notification yet.

```toml
[notifications]
enabled = true                 # false turns them off
command = ["my-notifier"]      # optional; receives the title and the message
```

## herdr command names

A subset of [herdr](https://herdr.dev) commands works, for muscle memory and
simple scripts. A pane is a tab, pane ids are tab ids and the output is
Atalaya's.

| Command | Same as |
| --- | --- |
| `workspace list` | `ws list` |
| `worktree create --branch B [--cwd P] [--base R]` | `ws create` |
| `worktree list`, `worktree remove --workspace S` | `ws list`, `ws rm` |
| `pane list`, `pane read ID [--lines N]`, `pane close ID` | `tab list`, `read`, `close` |
| `pane send-text ID TEXT`, `pane run ID CMD` | `tab send`, `tab send --enter` |
| `pane send-keys ID KEY...` | keys such as `Enter`, `Esc`, `Up`, `C-c` |

## Troubleshooting

- The daemon log is `data/daemon.log` in the Atalaya home directory.
- `ATALAYA_HOME` moves everything elsewhere, which is useful to try things out.
- A space that cleanup keeps shows why with `atalaya ws clean --dry-run`.
