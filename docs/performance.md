# Startup and memory

Measured on 2026-12-30, Apple M5, macOS 27.2, release build. One machine, small
repository: treat them as a reference, not a guarantee.

| Measure | Result |
| --- | --- |
| `daemon start`, cold (median of 10, max) | 23 ms, 38 ms |
| `atalaya ps` with a running daemon (median of 50, p95) | 6 ms, 11 ms |
| Daemon resident memory, no tabs | 7.8 MB |
| Daemon resident memory, 4 idle shells | 9.3 MB |
| Daemon CPU, 4 idle shells | 0.0 % |
| `atalaya` / `atalayad` size | 2.0 MB / 3.1 MB |

The first launch after installing is slower (about 300 ms here) while the
system checks the new binary. Memory of the shells and agents themselves is not
included, nor is the desktop app's web view, which has not been measured.
Scrollback is the main cost per tab and is bounded by `terminal.scrollback_lines`.
