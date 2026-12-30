# Threat model

Atalaya runs coding agents with your permissions. It is **not a sandbox**: an
agent, or anything typed into a tab, can do whatever your user can.

## What Atalaya protects

| Boundary | Threat | Defence |
| --- | --- | --- |
| Other local users | Driving your terminals through the API | Unix socket in a 0700 directory; owner-only named pipe on Windows; mutual HMAC challenge with a 0600 token |
| A repository you open | Running code when a space is created | Git hooks and fsmonitor disabled for Atalaya's own git calls; setup commands need trust bound to the exact file |
| A repository you open | Reading or writing outside the worktree | `.worktreeinclude` entries stay inside, symlinks are not followed, nothing is overwritten |
| A diff | Running programs or script | No external diff or textconv; rendered as text only; strict CSP |
| Comments and prompts | Pressing keys in a terminal | Control and bidirectional characters removed; agents only; refused while a permission prompt is showing |
| Cleanup | Losing work | Keeps a space on any doubt, including ignored files found nowhere else; never forces removal or deletes branches |
| A tampered worktree | Git running a program from its configuration | Refused unless `.git` still points into the registered repository; submodules are not inspected |
| Terminal output | Exhausting the daemon's memory | Bounded scrollback; over-long OSC strings are cut |
| Repository text | Escape sequences in your terminal | Removed from CLI output and notes |
| The desktop web view | Reaching more than it needs | Closed list of requests; no custom commands, trust or shutdown; no remote content |
| Notifications | Leaking screen content | Only agent, space name and state |

## What it does not protect against

- **Programs running as your user**, including every agent. They can read the
  token, the database and the configuration, and drive the API: a
  prompt-injected agent could trust a setup command or approve another agent's
  permission prompt.
- **An agent's own behavior**: prompt injection from repository content, issues
  or web pages is the agent's permission model's job.
- **A trusted setup command** runs on whatever the branch contains, including
  install scripts of its dependencies.
- **Git features other than hooks and fsmonitor**, such as clean and smudge
  filters already defined in *your* git configuration.
- **State detection** reads the screen. A program can print text that looks like
  a prompt or like work; never treat a state as a security signal. The
  permission-prompt refusal for comments is a safeguard, not a guarantee.
- **Files ignored by git** inside a removed space are deleted with it.
- **Terminal content** printed by agents reaches your terminal emulator or the
  web view's terminal; their escape sequence handling is trusted.

Also known and accepted:

- On Windows the token relies on inherited permissions; keep the Atalaya home
  inside your profile. Another user could take the pipe name first, which only
  denies service thanks to mutual authentication.
- A permission prompt appearing in the 100 ms before a comment's Enter would
  receive it.
- With the desktop app attached, both its terminal and the daemon may answer a
  program's terminal queries.
- A flaw that ran script in the desktop app's window could type into shells.
- Removing a space by hand deletes its ignored files.

## Supply chain

`Cargo.lock` and the npm lockfile are committed, npm runs without install
scripts, CI actions are pinned to commits, and CI fails on known advisories or
yanked crates. Builds are unsigned.
