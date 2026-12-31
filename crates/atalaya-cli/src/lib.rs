//! Command line client. With `--json`, results are printed as JSON on stdout
//! and errors as `{"error":{"code","message"}}` on stderr. Fields are only
//! added within a major version.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use atalaya_core::cleanup::CleanItem;
use atalaya_core::client::Client;
use atalaya_core::config::UserConfig;
use atalaya_core::github::PullRequest;
use atalaya_core::model::*;
use atalaya_core::names;
use atalaya_core::paths::Paths;
use atalaya_core::prompt;
use atalaya_core::protocol::{Request, encode};
use atalaya_core::{Error, Result};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "atalaya",
    version,
    about = "Run coding agents in parallel git worktrees"
)]
struct Cli {
    /// Print machine readable JSON
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Registered git repositories
    #[command(subcommand)]
    Repo(RepoCommand),
    /// Spaces: one worktree and branch each
    #[command(subcommand)]
    #[command(alias = "workspace")]
    Ws(WsCommand),
    /// Terminals inside a space
    #[command(subcommand)]
    Tab(TabCommand),
    /// Agents running in tabs
    #[command(subcommand)]
    Agent(AgentCommand),
    /// Spaces with their tabs and states
    Ps,
    /// Prompt templates
    Templates,
    /// Same as `tab`, with herdr's command names
    #[command(subcommand)]
    Pane(PaneCommand),
    /// Same as `ws`, with herdr's command names
    #[command(subcommand)]
    Worktree(WorktreeCommand),
    /// Terminal interface
    Tui,
    /// The background process
    #[command(subcommand)]
    Daemon(DaemonCommand),
}

#[derive(Subcommand)]
enum RepoCommand {
    /// Register a repository (default: the current directory)
    Add {
        path: Option<PathBuf>,
        #[arg(long)]
        name: Option<String>,
    },
    List,
    Rm {
        name: String,
    },
    /// Review and trust the setup command of a repository
    Trust {
        name: String,
        /// Do not ask for confirmation
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum WsCommand {
    /// Create a worktree on its own branch
    Create {
        repo: String,
        branch: String,
        /// Where a new branch starts (default: HEAD)
        #[arg(long)]
        base: Option<String>,
        /// Also open a tab running this agent
        #[arg(long)]
        agent: Option<AgentKind>,
    },
    List,
    /// Remove a space. Uncommitted changes are never discarded; ignored files
    /// are deleted with it
    Rm {
        space: String,
        #[arg(long)]
        close_tabs: bool,
    },
    Ps,
    /// Pull request and checks of a space
    Pr {
        space: String,
    },
    /// Remove spaces whose pull request was merged and nothing is using
    Clean {
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum TabCommand {
    /// Open a shell, an agent, or a command given after `--`
    New {
        space: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        agent: Option<AgentKind>,
        #[arg(last = true)]
        command: Vec<String>,
    },
    List,
    Rename {
        tab: i64,
        name: String,
    },
    /// Print the screen of a tab
    Read {
        tab: i64,
        /// Lines of history to include
        #[arg(long, default_value_t = 0)]
        lines: usize,
    },
    /// Type text into a tab (`-` reads it from stdin)
    Send {
        tab: i64,
        text: String,
        /// Press Enter afterwards
        #[arg(long)]
        enter: bool,
    },
    /// Run a stopped tab again
    Start {
        tab: i64,
    },
    Close {
        tab: i64,
    },
    /// Send a task to an agent, optionally through a template
    Prompt {
        tab: i64,
        task: String,
        #[arg(long)]
        template: Option<String>,
    },
}

/// The subset of herdr's `pane` commands with the same meaning. A pane is a
/// tab; output follows Atalaya's JSON, not herdr's.
#[derive(Subcommand)]
enum PaneCommand {
    List,
    Read {
        pane: i64,
        #[arg(long, default_value_t = 0)]
        lines: usize,
    },
    SendText {
        pane: i64,
        text: String,
    },
    SendKeys {
        pane: i64,
        #[arg(required = true)]
        keys: Vec<String>,
    },
    Run {
        pane: i64,
        command: String,
    },
    Close {
        pane: i64,
    },
}

#[derive(Subcommand)]
enum WorktreeCommand {
    List,
    Create {
        /// A directory inside a registered repository (default: here)
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long)]
        branch: String,
        #[arg(long)]
        base: Option<String>,
    },
    Remove {
        #[arg(long)]
        workspace: String,
    },
}

/// Bytes a terminal sends for a named key.
fn key_bytes(key: &str) -> Result<Vec<u8>> {
    let lower = key.to_ascii_lowercase();
    let named: &[u8] = match lower.as_str() {
        "enter" => b"\r",
        "tab" => b"\t",
        "esc" | "escape" => b"\x1b",
        "backspace" => b"\x7f",
        "space" => b" ",
        "up" => b"\x1b[A",
        "down" => b"\x1b[B",
        "right" => b"\x1b[C",
        "left" => b"\x1b[D",
        _ => {
            let letter = lower
                .strip_prefix("c-")
                .or_else(|| lower.strip_prefix("ctrl+"))
                .and_then(|rest| match rest.as_bytes() {
                    [c @ b'a'..=b'z'] => Some(c - b'a' + 1),
                    _ => None,
                });
            return letter
                .map(|byte| vec![byte])
                .ok_or_else(|| Error::invalid(format!("unknown key {key:?}")));
        }
    };
    Ok(named.to_vec())
}

/// Rewrites a herdr style command as the native one.
fn translate(command: Command, client: &mut Client) -> Result<Command> {
    let send = |pane, bytes: Vec<u8>| {
        Command::Tab(TabCommand::Send {
            tab: pane,
            text: String::from_utf8_lossy(&bytes).into_owned(),
            enter: false,
        })
    };
    Ok(match command {
        Command::Pane(PaneCommand::List) => Command::Tab(TabCommand::List),
        Command::Pane(PaneCommand::Read { pane, lines }) => {
            Command::Tab(TabCommand::Read { tab: pane, lines })
        }
        Command::Pane(PaneCommand::SendText { pane, text }) => send(pane, text.into_bytes()),
        Command::Pane(PaneCommand::SendKeys { pane, keys }) => {
            let mut bytes = Vec::new();
            for key in keys {
                bytes.extend(key_bytes(&key)?);
            }
            send(pane, bytes)
        }
        Command::Pane(PaneCommand::Run { pane, command }) => Command::Tab(TabCommand::Send {
            tab: pane,
            text: command,
            enter: true,
        }),
        Command::Pane(PaneCommand::Close { pane }) => Command::Tab(TabCommand::Close { tab: pane }),
        Command::Worktree(WorktreeCommand::List) => Command::Ws(WsCommand::List),
        Command::Worktree(WorktreeCommand::Create { cwd, branch, base }) => {
            let cwd = match cwd {
                Some(cwd) => cwd,
                None => std::env::current_dir()?,
            }
            .canonicalize()?;
            let repos: Vec<Repo> = client.call(Request::RepoList)?;
            let repo = repos
                .into_iter()
                .filter(|r| cwd.starts_with(&r.path))
                .max_by_key(|r| r.path.components().count())
                .ok_or_else(|| Error::NotFound("no registered repository there".into()))?;
            Command::Ws(WsCommand::Create {
                repo: repo.name,
                branch,
                base,
                agent: None,
            })
        }
        Command::Worktree(WorktreeCommand::Remove { workspace }) => Command::Ws(WsCommand::Rm {
            space: workspace,
            close_tabs: false,
        }),
        other => other,
    })
}

#[derive(Subcommand)]
enum AgentCommand {
    Status,
    /// Report a state from an agent hook. Silent outside an Atalaya tab
    Hook {
        #[arg(value_parser = parse_state)]
        state: AgentState,
    },
}

fn parse_state(value: &str) -> std::result::Result<AgentState, String> {
    serde_json::from_value(serde_json::Value::String(value.to_string()))
        .map_err(|_| "use working, waiting, blocked or attention".to_string())
}

#[derive(Subcommand)]
enum DaemonCommand {
    Start,
    /// Stop the daemon and every terminal
    Stop,
    Status,
}

pub fn main() -> ExitCode {
    let cli = Cli::parse();
    let json = cli.json;
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if json {
                eprintln!(
                    "{}",
                    serde_json::json!({ "error": { "code": e.code(), "message": e.to_string() } })
                );
            } else {
                eprintln!("error: {}", names::printable(&e.to_string()));
            }
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    let paths = Paths::from_env()?;
    let out = Output { json: cli.json };

    if let Command::Daemon(command) = &cli.command {
        return daemon(command, &paths, &out);
    }
    if let Command::Agent(AgentCommand::Hook { state }) = &cli.command {
        return hook(*state, &paths);
    }
    if let Command::Tui = cli.command {
        return atalaya_tui::run(paths);
    }
    let mut client = Client::connect_or_start(&paths)?;

    match translate(cli.command, &mut client)? {
        Command::Templates => {
            let config = UserConfig::load(&paths.user_config())?;
            let all = prompt::templates(&config.templates);
            out.print(&all, || {
                all.iter()
                    .map(|(name, text)| format!("{name}:\n  {}", text.replace('\n', "\n  ")))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        }
        Command::Tab(TabCommand::Prompt {
            tab,
            task,
            template,
        }) => {
            let text = match template {
                Some(name) => {
                    let config = UserConfig::load(&paths.user_config())?;
                    prompt::render(&config.templates, &name, &task)?
                }
                None => task,
            };
            client.call::<()>(Request::TabPrompt { tab, text })?;
            out.done()
        }
        Command::Repo(RepoCommand::Add { path, name }) => {
            let path = match path {
                Some(path) => path,
                None => std::env::current_dir()?,
            };
            let repo: Repo = client.call(Request::RepoAdd {
                path: path.canonicalize()?,
                name,
            })?;
            out.print(&repo, || {
                format!("added {} ({})", repo.name, repo.path.display())
            })
        }
        Command::Repo(RepoCommand::List) => {
            let repos: Vec<Repo> = client.call(Request::RepoList)?;
            out.print(&repos, || {
                table(
                    repos
                        .iter()
                        .map(|r| vec![r.name.clone(), r.path.display().to_string()]),
                )
            })
        }
        Command::Repo(RepoCommand::Rm { name }) => {
            client.call::<()>(Request::RepoRemove { name })?;
            out.done()
        }
        Command::Repo(RepoCommand::Trust { name, yes }) => {
            let setup: Option<Setup> = client.call(Request::RepoSetup { name: name.clone() })?;
            let Some(setup) = setup else {
                return Err(Error::NotFound("the repository declares no setup".into()));
            };
            if !yes {
                eprintln!(
                    "{name} wants to run, in every new space:\n\n  {:?}\n",
                    setup.command
                );
                eprintln!("It runs with your permissions on whatever the branch contains.");
                eprint!("Trust it? [y/N] ");
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer)?;
                if !answer.trim().eq_ignore_ascii_case("y") {
                    return Err(Error::invalid("not trusted"));
                }
            }
            client.call::<()>(Request::RepoTrust {
                name,
                hash: setup.hash,
            })?;
            out.done()
        }
        Command::Ws(WsCommand::Pr { space }) => {
            let pr: Option<PullRequest> = client.call(Request::SpacePr { space })?;
            out.print(&pr, || match &pr {
                Some(pr) => format!(
                    "#{} {} {}\nchecks: {} passed, {} failed, {} pending\n{}",
                    pr.number,
                    pr.state.to_lowercase(),
                    pr.title,
                    pr.checks.passed,
                    pr.checks.failed,
                    pr.checks.pending,
                    pr.url
                ),
                None => "no pull request".to_string(),
            })
        }
        Command::Ws(WsCommand::Clean { dry_run }) => {
            let report: Vec<CleanItem> = client.call(Request::SpaceClean { dry_run })?;
            out.print(&report, || {
                table(report.iter().map(|i| {
                    vec![
                        i.space.clone(),
                        i.action.clone(),
                        i.reason.clone().unwrap_or_default(),
                    ]
                }))
            })
        }
        Command::Ws(WsCommand::Create {
            repo,
            branch,
            base,
            agent,
        }) => {
            let mut space: SpaceInfo = client.call(Request::SpaceCreate { repo, branch, base })?;
            if agent.is_some() {
                let tab = client.call(Request::TabNew {
                    space: space.space.name.clone(),
                    name: None,
                    agent,
                    command: None,
                    size: None,
                })?;
                space.tabs.push(tab);
            }
            out.print(&space, || {
                let mut text = format!(
                    "created {} at {}",
                    space.space.name,
                    space.space.path.display()
                );
                for note in &space.notes {
                    text.push_str("\n  ");
                    text.push_str(note);
                }
                text
            })
        }
        Command::Ws(WsCommand::List) => {
            let spaces: Vec<SpaceInfo> = client.call(Request::SpaceList)?;
            out.print(&spaces, || {
                table(spaces.iter().map(|s| {
                    vec![
                        s.space.name.clone(),
                        s.space.branch.clone(),
                        s.space.path.display().to_string(),
                    ]
                }))
            })
        }
        Command::Ws(WsCommand::Ps) | Command::Ps => {
            let spaces: Vec<SpaceInfo> = client.call(Request::SpaceList)?;
            out.print(&spaces, || {
                table(spaces.iter().flat_map(|s| {
                    if s.tabs.is_empty() {
                        vec![vec![s.space.name.clone()]]
                    } else {
                        s.tabs
                            .iter()
                            .map(|t| {
                                let mut row = vec![s.space.name.clone()];
                                row.extend(tab_row(t));
                                row
                            })
                            .collect()
                    }
                }))
            })
        }
        Command::Ws(WsCommand::Rm { space, close_tabs }) => {
            client.call::<()>(Request::SpaceRemove { space, close_tabs })?;
            out.done()
        }
        Command::Tab(TabCommand::New {
            space,
            name,
            agent,
            command,
        }) => {
            let tab: TabInfo = client.call(Request::TabNew {
                space,
                name,
                agent,
                command: (!command.is_empty()).then_some(command),
                size: None,
            })?;
            out.print(&tab, || {
                format!("opened tab {} ({})", tab.tab.id, tab.tab.name)
            })
        }
        Command::Tab(TabCommand::List) => {
            let tabs: Vec<TabInfo> = client.call(Request::TabList)?;
            out.print(&tabs, || table(tabs.iter().map(tab_row)))
        }
        Command::Tab(TabCommand::Rename { tab, name }) => {
            let tab: TabInfo = client.call(Request::TabRename { tab, name })?;
            out.print(&tab, || format!("renamed to {}", tab.tab.name))
        }
        Command::Tab(TabCommand::Read { tab, lines }) => {
            let value: serde_json::Value = client.call(Request::TabRead {
                tab,
                lines: Some(lines),
            })?;
            out.print(&value, || value["text"].as_str().unwrap_or("").to_string())
        }
        Command::Tab(TabCommand::Send { tab, text, enter }) => {
            let mut bytes = if text == "-" {
                read_input(std::io::stdin().lock())?
            } else {
                text.into_bytes()
            };
            if enter {
                bytes.push(b'\r');
            }
            client.call::<()>(Request::TabSend {
                tab,
                data: encode(&bytes),
            })?;
            out.done()
        }
        Command::Tab(TabCommand::Start { tab }) => {
            let tab: TabInfo = client.call(Request::TabStart { tab })?;
            out.print(&tab, || format!("started tab {}", tab.tab.id))
        }
        Command::Tab(TabCommand::Close { tab }) => {
            client.call::<()>(Request::TabClose { tab })?;
            out.done()
        }
        Command::Agent(AgentCommand::Status) => {
            let tabs: Vec<TabInfo> = client.call(Request::TabList)?;
            let agents: Vec<TabInfo> = tabs.into_iter().filter(|t| t.tab.agent.is_some()).collect();
            out.print(&agents, || table(agents.iter().map(tab_row)))
        }
        Command::Pane(_) | Command::Worktree(_) => unreachable!("translated above"),
        Command::Tui | Command::Daemon(_) | Command::Agent(AgentCommand::Hook { .. }) => {
            unreachable!("handled before connecting")
        }
    }
}

/// Hooks also run outside Atalaya, and agents may read their output, so this
/// never starts anything and never prints.
fn hook(state: AgentState, paths: &Paths) -> Result<()> {
    let Some(tab) = std::env::var("ATALAYA_TAB_ID")
        .ok()
        .and_then(|v| v.parse().ok())
    else {
        return Ok(());
    };
    if let Ok(mut client) = Client::connect(paths) {
        client.call::<()>(Request::AgentHook { tab, state })?;
    }
    Ok(())
}

fn daemon(command: &DaemonCommand, paths: &Paths, out: &Output) -> Result<()> {
    match command {
        DaemonCommand::Start => {
            Client::connect_or_start(paths)?;
            out.done()
        }
        DaemonCommand::Stop => {
            if let Some(client) = Client::connect_if_running(paths)? {
                client.shutdown(paths)?;
            }
            out.done()
        }
        DaemonCommand::Status => {
            let running = Client::connect_if_running(paths)?.is_some();
            out.print(&serde_json::json!({ "running": running }), || {
                if running { "running" } else { "stopped" }.to_string()
            })
        }
    }
}

/// Largest text `tab send -` accepts. Encoded, it stays within one request.
const MAX_INPUT: usize = 512 * 1024;

/// Reads the whole input or fails: a truncated prompt or command must never
/// reach a terminal.
fn read_input(input: impl Read) -> Result<Vec<u8>> {
    let mut buffer = Vec::new();
    input.take(MAX_INPUT as u64 + 1).read_to_end(&mut buffer)?;
    if buffer.len() > MAX_INPUT {
        return Err(Error::invalid(format!(
            "input is larger than {} KiB; nothing was sent",
            MAX_INPUT / 1024
        )));
    }
    Ok(buffer)
}

fn tab_row(tab: &TabInfo) -> Vec<String> {
    vec![
        tab.tab.id.to_string(),
        tab.tab.name.clone(),
        tab.tab.agent.map_or("-", AgentKind::as_str).to_string(),
        tab.state.as_str().to_string(),
    ]
}

/// Columns padded to the widest cell.
fn table(rows: impl Iterator<Item = Vec<String>>) -> String {
    let rows: Vec<Vec<String>> = rows.collect();
    let mut widths: Vec<usize> = Vec::new();
    for row in &rows {
        widths.resize(widths.len().max(row.len()), 0);
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    rows.iter()
        .map(|row| {
            row.iter()
                .zip(&widths)
                .map(|(cell, width)| format!("{cell:<width$}"))
                .collect::<Vec<_>>()
                .join("  ")
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

struct Output {
    json: bool,
}

impl Output {
    fn print(&self, value: &impl serde::Serialize, human: impl FnOnce() -> String) -> Result<()> {
        let text = if self.json {
            serde_json::to_string_pretty(value)?
        } else {
            // Names, titles and notes come from repositories and GitHub.
            names::printable(&human())
        };
        if !text.is_empty() {
            // A closed pipe (`| head`) is not an error.
            let _ = writeln!(std::io::stdout(), "{text}");
        }
        Ok(())
    }

    fn done(&self) -> Result<()> {
        self.print(&serde_json::json!({ "ok": true }), String::new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_is_read_whole_up_to_the_limit() {
        let exact = vec![b'a'; MAX_INPUT];
        assert_eq!(read_input(exact.as_slice()).unwrap(), exact);
        assert!(read_input(vec![b'a'; MAX_INPUT + 1].as_slice()).is_err());
    }
}
