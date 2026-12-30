# Security

## Reporting a vulnerability

Please do not open a public issue. Use GitHub's private vulnerability reporting
("Security" tab, "Report a vulnerability") with steps to reproduce.

## Model

Atalaya runs coding agents with the permissions of your user account.

**A worktree is not a sandbox.** It separates files and branches, nothing else.
An agent, or a script it runs, can read and write whatever you can.

What Atalaya does protect:

- The daemon listens on a Unix socket inside a `0700` directory (Windows: a
  named pipe restricted to its owner). No TCP ports.
- Clients and daemon authenticate each other with an HMAC challenge over a
  random secret stored with mode `0600`. The secret is never sent.
- Messages, connections, terminal history and subscriber queues are bounded.
- Git runs without a shell, with repository hooks and `fsmonitor` disabled.
- A new branch never tracks a differently named remote branch, and a space with
  uncommitted changes is never removed.
- Repository files are untrusted input. They cannot change agent commands.
- Agents keep their default permission prompts. Atalaya never adds flags that
  skip them.
- No telemetry. Terminal content is never written to the daemon log.

Out of scope: other processes already running as your user (they can read the
secret, attach a debugger or edit your configuration).
