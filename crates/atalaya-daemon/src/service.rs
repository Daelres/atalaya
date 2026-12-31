//! What each request does.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use atalaya_core::cleanup::{CleanItem, Facts, keep_reason};
use atalaya_core::config::{
    REPO_CONFIG_FILE, RepoConfig, UserConfig, read_limited, validate_command,
};
use atalaya_core::diff::{self, Diff};
use atalaya_core::git::Git;
use atalaya_core::github::{GitHub, PullRequest};
use atalaya_core::include::copy_included;
use atalaya_core::model::*;
use atalaya_core::paths::{Paths, private_dir};
use atalaya_core::prompt;
use atalaya_core::protocol::{Event, Request, Size, decode};
use atalaya_core::state::Store;
use atalaya_core::{Error, Result, directory_name, names};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::notify;
use crate::terminal::{Spawn, Terminal, lock};

pub struct Service {
    paths: Paths,
    git: Git,
    store: Mutex<Store>,
    terminals: Mutex<HashMap<i64, Arc<Terminal>>>,
    /// Serializes changes to worktrees and tabs so checks stay true.
    changes: Mutex<()>,
    /// Last state seen per tab, to notify only when it changes.
    states: Mutex<HashMap<i64, AgentState>>,
    system_notifications: AtomicBool,
}

impl Service {
    pub fn new(paths: Paths) -> Result<Self> {
        Ok(Service {
            git: Git::discover()?,
            store: Mutex::new(Store::open(&paths.database())?),
            terminals: Mutex::default(),
            changes: Mutex::default(),
            states: Mutex::default(),
            system_notifications: AtomicBool::new(false),
            paths,
        })
    }

    pub fn handle(&self, request: Request) -> Result<Value> {
        match request {
            Request::Ping => to_value(json!({ "version": env!("CARGO_PKG_VERSION") })),
            Request::RepoAdd { path, name } => to_value(self.repo_add(path, name)?),
            Request::RepoList => to_value(lock(&self.store).repos()?),
            Request::RepoRemove { name } => {
                let _guard = lock(&self.changes);
                to_value(lock(&self.store).remove_repo(&name)?)
            }
            Request::SpaceCreate { repo, branch, base } => {
                to_value(self.space_create(&repo, &branch, base.as_deref())?)
            }
            Request::RepoSetup { name } => to_value(self.repo_setup(&name)?),
            Request::RepoTrust { name, hash } => to_value(self.repo_trust(&name, &hash)?),
            Request::SpacePr { space } => to_value(self.space_pr(&space)?),
            Request::SpaceClean { dry_run } => to_value(self.clean(dry_run)?),
            Request::SpaceDiff { space } => to_value(self.space_diff(&space)?),
            Request::TabComment {
                tab,
                file,
                line,
                comment,
            } => {
                self.comment(tab, &file, line, &comment)?;
                Ok(Value::Null)
            }
            Request::TabPrompt { tab, text } => {
                self.type_into_agent(tab, &prompt::clean(&text)?)?;
                Ok(Value::Null)
            }
            Request::SpaceList => to_value(self.spaces()?),
            Request::SpaceRemove { space, close_tabs } => {
                to_value(self.space_remove(&space, close_tabs)?)
            }
            Request::TabNew {
                space,
                name,
                agent,
                command,
                size,
            } => to_value(self.tab_new(&space, name, agent, command, size)?),
            Request::TabList => {
                let tabs = lock(&self.store).tabs()?;
                to_value(tabs.into_iter().map(|t| self.info(t)).collect::<Vec<_>>())
            }
            Request::TabRename { tab, name } => {
                names::tab_name(&name)?;
                let tab = lock(&self.store).rename_tab(tab, &name)?;
                to_value(self.info(tab))
            }
            Request::TabRead { tab, lines } => {
                let text = self.terminal(tab)?.read(lines.unwrap_or(0));
                to_value(json!({ "text": text }))
            }
            Request::TabSend { tab, data } => to_value(self.terminal(tab)?.send(decode(&data)?)?),
            Request::TabResize { tab, size } => to_value(self.terminal(tab)?.resize(size)?),
            Request::AgentHook { tab, state } => {
                self.terminal(tab)?.hook(state);
                Ok(Value::Null)
            }
            Request::TabStart { tab } => to_value(self.tab_start(tab)?),
            Request::TabClose { tab } => to_value(self.tab_close(tab)?),
            Request::TabAttach { .. } | Request::Shutdown => {
                Err(Error::Protocol("handled by the connection".into()))
            }
        }
    }

    fn config(&self) -> Result<UserConfig> {
        UserConfig::load(&self.paths.user_config())
    }

    fn repo_add(&self, path: PathBuf, name: Option<String>) -> Result<Repo> {
        if !path.is_absolute() {
            return Err(Error::invalid("the repository path must be absolute"));
        }
        let root = self.git.repo_root(&path)?;
        let name = match name {
            Some(name) => name,
            None => root
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| Error::invalid("give the repository a name"))?
                .to_string(),
        };
        names::repo_name(&name)?;
        let repo = Repo { name, path: root };
        lock(&self.store).add_repo(&repo)?;
        Ok(repo)
    }

    fn space_create(&self, repo: &str, branch: &str, base: Option<&str>) -> Result<SpaceInfo> {
        names::branch(branch)?;
        let _guard = lock(&self.changes);
        let repo = lock(&self.store).repo(repo)?;
        let root = self
            .config()?
            .worktrees_dir
            .unwrap_or_else(|| self.paths.default_worktrees());
        let dir = directory_name(branch);
        let name = format!("{}/{dir}", repo.name);
        let parent = root.join(&repo.name);
        let path = parent.join(&dir);
        if lock(&self.store).space(&name).is_ok() || path.symlink_metadata().is_ok() {
            return Err(Error::Conflict(format!(
                "{name} already exists (branches that differ only in '/' and '-' share a directory)"
            )));
        }
        private_dir(&parent)?;
        // Remember where a new branch starts, for its diff.
        let start = match base {
            Some(base) => Some(base.to_string()),
            None if !self.git.branch_exists(&repo.path, branch)? => {
                let head = self.git.run(&repo.path, ["rev-parse", "HEAD"])?;
                Some(head.trim().to_string())
            }
            None => None,
        };
        self.git.add_worktree(&repo.path, &path, branch, base)?;
        let path = path.canonicalize()?;
        let added = lock(&self.store).add_space(&repo.name, &name, branch, &path, start.as_deref());
        let space = match added {
            Ok(space) => space,
            Err(e) => {
                let _ = self.git.remove_worktree(&repo.path, &path);
                return Err(e);
            }
        };
        let notes = self.prepare(&repo, &space);
        let tabs = lock(&self.store)
            .tabs()?
            .into_iter()
            .filter(|t| t.space_id == space.id)
            .map(|t| self.info(t))
            .collect();
        Ok(SpaceInfo { space, tabs, notes })
    }

    /// Copies local files and runs the trusted setup command. The space exists
    /// either way; problems are reported as notes.
    fn prepare(&self, repo: &Repo, space: &Space) -> Vec<String> {
        let mut notes = Vec::new();
        match copy_included(&repo.path, &space.path) {
            Ok(copied) => {
                if copied.files > 0 {
                    notes.push(format!("copied {} local files", copied.files));
                }
                notes.extend(copied.skipped.iter().map(|s| format!("skipped {s}")));
            }
            Err(e) => notes.push(format!("local files were not copied: {e}")),
        }
        match self.setup_for(&repo.name, &space.path) {
            Ok(Some(setup)) if setup.trusted => {
                if let Err(e) = self.run_setup(space, setup.command) {
                    notes.push(format!("setup did not start: {e}"));
                } else {
                    notes.push("setup is running in the \"setup\" tab".into());
                }
            }
            Ok(Some(_)) => notes.push(format!(
                "setup not run: review it with `atalaya repo trust {}`",
                repo.name
            )),
            Ok(None) => {}
            Err(e) => notes.push(format!("setup ignored: {e}")),
        }
        // Notes quote repository content and end up in terminals.
        notes.iter().map(|n| names::printable(n)).collect()
    }

    /// Reads the setup command from `dir` and whether that exact file is trusted.
    fn setup_for(&self, repo: &str, dir: &Path) -> Result<Option<Setup>> {
        let Some(text) = read_limited(&dir.join(REPO_CONFIG_FILE))? else {
            return Ok(None);
        };
        let Some(command) = RepoConfig::parse(&text)?.setup.install else {
            return Ok(None);
        };
        let hash = atalaya_core::paths::hex(&Sha256::digest(text.as_bytes()));
        let trusted = lock(&self.store).trusted_hash(repo)?.as_deref() == Some(hash.as_str());
        Ok(Some(Setup {
            command,
            hash,
            trusted,
        }))
    }

    fn repo_setup(&self, name: &str) -> Result<Option<Setup>> {
        let repo = lock(&self.store).repo(name)?;
        self.setup_for(name, &repo.path)
    }

    fn repo_trust(&self, name: &str, hash: &str) -> Result<()> {
        match self.repo_setup(name)? {
            Some(setup) if setup.hash == hash => lock(&self.store).trust(name, hash),
            Some(_) => Err(Error::Conflict(
                "atalaya.toml changed since it was shown; review it again".into(),
            )),
            None => Err(Error::NotFound("the repository declares no setup".into())),
        }
    }

    /// The caller holds `changes`.
    fn run_setup(&self, space: &Space, command: Vec<String>) -> Result<()> {
        let config = self.config()?;
        let tab = lock(&self.store).add_tab(&Tab {
            id: 0,
            space_id: space.id,
            name: "setup".into(),
            agent: None,
            command,
        })?;
        let started = self.start(&tab, space, &config, Size::default());
        if started.is_err() {
            lock(&self.store).remove_tab(tab.id)?;
        }
        started
    }

    fn space_diff(&self, key: &str) -> Result<Diff> {
        let (space, repo) = {
            let store = lock(&self.store);
            let space = store.space(key)?;
            let repo = store.repo(&space.repo)?;
            (space, repo)
        };
        let base = match &space.base {
            Some(base) => base.clone(),
            None => self
                .git
                .run(&repo.path, ["rev-parse", "HEAD"])?
                .trim()
                .to_string(),
        };
        self.git.verify_worktree(&repo.path, &space.path)?;
        diff::of_worktree(&self.git, &space.path, &base)
    }

    fn comment(&self, id: i64, file: &str, line: u32, comment: &str) -> Result<()> {
        self.type_into_agent(id, &diff::review_comment(file, line, comment)?)
    }

    /// Only agents are typed into: a shell would execute the text. A waiting
    /// permission prompt refuses too, because Enter would accept it.
    fn type_into_agent(&self, id: i64, message: &str) -> Result<()> {
        let tab = lock(&self.store).tab(id)?;
        if tab.agent.is_none() {
            return Err(Error::Conflict("this can only be sent to an agent".into()));
        }
        let terminal = self.terminal(id)?;
        terminal.tick();
        if terminal.state() == AgentState::Blocked {
            return Err(Error::Conflict(
                "the agent is asking something; answer it first".into(),
            ));
        }
        let text = if terminal.bracketed_paste() {
            format!("\x1b[200~{message}\x1b[201~")
        } else {
            // Without paste mode every line break would send what precedes it.
            message.replace('\n', " ")
        };
        terminal.send(text.into_bytes())?;
        // Sent apart so that it is not taken as part of the paste.
        std::thread::sleep(Duration::from_millis(100));
        terminal.send(b"\r".to_vec())
    }

    fn github(&self, config: &UserConfig) -> Result<GitHub> {
        GitHub::new(config.github.program.as_deref())
    }

    fn space_pr(&self, key: &str) -> Result<Option<PullRequest>> {
        let space = lock(&self.store).space(key)?;
        self.github(&self.config()?)?
            .pull_request(&space.path, &space.branch)
    }

    /// Removes merged spaces that nothing is using. Also prunes worktrees.
    pub fn clean(&self, dry_run: bool) -> Result<Vec<CleanItem>> {
        let config = self.config()?;
        let github = self.github(&config)?;
        let (spaces, repos) = {
            let store = lock(&self.store);
            (store.spaces()?, store.repos()?)
        };
        let mut report = Vec::new();
        for space in spaces {
            let kept = |reason: String| CleanItem {
                space: space.name.clone(),
                action: "kept".into(),
                reason: Some(reason),
            };
            // GitHub is asked outside the lock: it can take seconds.
            let remote = (|| -> Result<_> {
                let pr = github.pull_request(&space.path, &space.branch)?;
                let merged = pr.as_ref().is_some_and(|p| p.state == "MERGED");
                Ok(if merged {
                    (
                        pr,
                        github.default_branch(&space.path)?,
                        github.open_pull_requests(&space.path, &space.branch)?,
                    )
                } else {
                    (pr, String::new(), 0)
                })
            })();
            let (pull_request, default_branch, open_pull_requests) = match remote {
                Ok(remote) => remote,
                Err(e) => {
                    report.push(kept(format!("could not ask GitHub: {e}")));
                    continue;
                }
            };
            let _guard = lock(&self.changes);
            let local = (|| -> Result<_> {
                let repo = repos
                    .iter()
                    .find(|r| r.name == space.repo)
                    .ok_or_else(|| Error::NotFound("repository".into()))?;
                self.git.verify_worktree(&repo.path, &space.path)?;
                let head = self.git.run(&space.path, ["rev-parse", "HEAD"])?;
                // Submodules count as changes: git would refuse to remove it.
                let dirty =
                    self.git.has_submodules(&space.path)? || self.git.is_dirty(&space.path)?;
                let ignored_files = !config.cleanup.delete_ignored
                    && self
                        .git
                        .ignored(&space.path)?
                        .iter()
                        .any(|path| !is_copy(&repo.path, &space.path, path));
                Ok((head.trim().to_string(), dirty, ignored_files))
            })();
            let (head, dirty, ignored_files) = match local {
                Ok(local) => local,
                Err(e) => {
                    report.push(kept(format!("could not inspect it: {e}")));
                    continue;
                }
            };
            let idle = Duration::from_secs(config.cleanup.idle_minutes.saturating_mul(60));
            let tabs: Vec<Tab> = lock(&self.store)
                .tabs()?
                .into_iter()
                .filter(|t| t.space_id == space.id)
                .collect();
            let terminals: Vec<(bool, Arc<Terminal>)> = tabs
                .iter()
                .filter_map(|t| Some((t.agent.is_some(), self.terminal(t.id).ok()?)))
                .filter(|(_, terminal)| terminal.is_running())
                .collect();
            let facts = Facts {
                pull_request,
                default_branch,
                head,
                dirty,
                ignored_files,
                open_pull_requests,
                busy: terminals
                    .iter()
                    .any(|(agent, t)| *agent || t.has_children()),
                recently_active: terminals.iter().any(|(_, t)| t.idle() < idle)
                    || recently_modified(&self.git, &space, idle),
            };
            if let Some(reason) = keep_reason(&facts) {
                report.push(kept(reason.into()));
                continue;
            }
            let mut item = CleanItem {
                space: space.name.clone(),
                action: "would_remove".into(),
                reason: None,
            };
            if !dry_run {
                for tab in &tabs {
                    self.drop_terminal(tab.id);
                }
                let removed = repos
                    .iter()
                    .find(|r| r.name == space.repo)
                    .ok_or_else(|| Error::NotFound("repository".into()))
                    .and_then(|repo| self.git.remove_worktree(&repo.path, &space.path));
                match removed {
                    Ok(()) => {
                        lock(&self.store).remove_space(space.id)?;
                        item.action = "removed".into();
                    }
                    Err(e) => item = kept(e.to_string()),
                }
            }
            report.push(item);
        }
        if !dry_run {
            for repo in repos {
                if let Err(e) = self.git.prune_worktrees(&repo.path) {
                    eprintln!("prune failed: {}", e.code());
                }
            }
        }
        Ok(report)
    }

    /// Runs the automatic cleanup when it is enabled and due.
    pub fn automatic_clean(&self, since_last: Duration) -> bool {
        let Ok(config) = self.config() else {
            return false;
        };
        let every = Duration::from_secs(config.cleanup.interval_minutes.max(1) * 60);
        if !config.cleanup.automatic || since_last < every {
            return false;
        }
        match self.clean(false) {
            Ok(report) => {
                for item in report.iter().filter(|i| i.action == "removed") {
                    eprintln!("cleanup removed {}", item.space);
                }
            }
            Err(e) => eprintln!("cleanup failed: {}", e.code()),
        }
        true
    }

    fn spaces(&self) -> Result<Vec<SpaceInfo>> {
        let (spaces, tabs) = {
            let store = lock(&self.store);
            (store.spaces()?, store.tabs()?)
        };
        Ok(spaces
            .into_iter()
            .map(|space| SpaceInfo {
                tabs: tabs
                    .iter()
                    .filter(|t| t.space_id == space.id)
                    .map(|t| self.info(t.clone()))
                    .collect(),
                space,
                notes: Vec::new(),
            })
            .collect())
    }

    fn space_remove(&self, key: &str, close_tabs: bool) -> Result<()> {
        let _guard = lock(&self.changes);
        let (space, repo, tabs) = {
            let store = lock(&self.store);
            let space = store.space(key)?;
            let repo = store.repo(&space.repo)?;
            let tabs: Vec<Tab> = store
                .tabs()?
                .into_iter()
                .filter(|t| t.space_id == space.id)
                .collect();
            (space, repo, tabs)
        };
        let running = tabs
            .iter()
            .filter(|t| self.info((*t).clone()).running)
            .count();
        if running > 0 && !close_tabs {
            return Err(Error::Conflict(format!(
                "{} has {running} running tabs; close them or ask to close them",
                space.name
            )));
        }
        let exists = space.path.symlink_metadata().is_ok();
        // Check before closing anything: a refusal must change nothing.
        if exists {
            self.git.verify_worktree(&repo.path, &space.path)?;
        }
        if exists && self.git.has_submodules(&space.path)? {
            return Err(Error::Conflict(format!(
                "{} has checked out submodules; remove it with git",
                space.name
            )));
        }
        if exists && self.git.is_dirty(&space.path)? {
            return Err(Error::Conflict(format!(
                "{} has uncommitted changes; commit or discard them first",
                space.name
            )));
        }
        for tab in &tabs {
            self.drop_terminal(tab.id);
        }
        if exists {
            self.git.remove_worktree(&repo.path, &space.path)?;
        } else {
            self.git.prune_worktrees(&repo.path)?;
        }
        lock(&self.store).remove_space(space.id)
    }

    fn tab_new(
        &self,
        space: &str,
        name: Option<String>,
        agent: Option<AgentKind>,
        command: Option<Vec<String>>,
        size: Option<Size>,
    ) -> Result<TabInfo> {
        let _guard = lock(&self.changes);
        let config = self.config()?;
        let space = lock(&self.store).space(space)?;
        let command = command.unwrap_or_else(|| match agent {
            Some(agent) => config.agent_command(agent),
            None => config.shell_command(),
        });
        validate_command(&command)?;
        let name = match name {
            Some(name) => name,
            None => {
                let stem = agent.map_or("shell", AgentKind::as_str);
                let taken: Vec<String> = lock(&self.store)
                    .tabs()?
                    .into_iter()
                    .filter(|t| t.space_id == space.id)
                    .map(|t| t.name)
                    .collect();
                std::iter::once(stem.to_string())
                    .chain((2..).map(|n| format!("{stem}-{n}")))
                    .find(|candidate| !taken.contains(candidate))
                    .expect("the sequence is infinite")
            }
        };
        names::tab_name(&name)?;
        let tab = lock(&self.store).add_tab(&Tab {
            id: 0,
            space_id: space.id,
            name,
            agent,
            command,
        })?;
        match self.start(&tab, &space, &config, size.unwrap_or_default()) {
            Ok(()) => Ok(self.info(tab)),
            Err(e) => {
                lock(&self.store).remove_tab(tab.id)?;
                Err(e)
            }
        }
    }

    fn start(&self, tab: &Tab, space: &Space, config: &UserConfig, size: Size) -> Result<()> {
        let env = [
            ("ATALAYA_TAB_ID", tab.id.to_string()),
            ("ATALAYA_SPACE", space.name.clone()),
        ];
        let terminal = Terminal::spawn(Spawn {
            command: &tab.command,
            cwd: &space.path,
            env: &env,
            size,
            scrollback: config.terminal.scrollback_lines,
            agent: tab.agent,
        })?;
        eprintln!(
            "started tab {} (pid {})",
            tab.id,
            terminal.pid().unwrap_or(0)
        );
        lock(&self.terminals).insert(tab.id, terminal);
        Ok(())
    }

    fn tab_start(&self, id: i64) -> Result<TabInfo> {
        let _guard = lock(&self.changes);
        let config = self.config()?;
        let (tab, space) = {
            let store = lock(&self.store);
            let tab = store.tab(id)?;
            let space = store.space(&tab.space_id.to_string())?;
            (tab, space)
        };
        if self.info(tab.clone()).running {
            return Err(Error::Conflict("the tab is already running".into()));
        }
        self.start(&tab, &space, &config, Size::default())?;
        Ok(self.info(tab))
    }

    fn tab_close(&self, id: i64) -> Result<()> {
        let _guard = lock(&self.changes);
        lock(&self.store).tab(id)?;
        self.drop_terminal(id);
        lock(&self.store).remove_tab(id)
    }

    fn drop_terminal(&self, id: i64) {
        let terminal = lock(&self.terminals).remove(&id);
        if let Some(terminal) = terminal {
            terminal.kill();
        }
    }

    pub fn close_all(&self) {
        let terminals: Vec<_> = lock(&self.terminals).drain().collect();
        for (_, terminal) in terminals {
            terminal.kill();
        }
    }

    /// Brings tabs back after a restart. Only plain shells restart by default;
    /// agents need `restore.agents`, and custom commands never run on their own.
    pub fn restore(&self) {
        let _guard = lock(&self.changes);
        let result = (|| -> Result<()> {
            let config = self.config()?;
            let (tabs, spaces) = {
                let store = lock(&self.store);
                (store.tabs()?, store.spaces()?)
            };
            for tab in tabs {
                let allowed = match tab.agent {
                    Some(agent) => {
                        config.restore.agents && tab.command == config.agent_command(agent)
                    }
                    None => config.restore.shells && tab.command == config.shell_command(),
                };
                let Some(space) = spaces.iter().find(|s| s.id == tab.space_id) else {
                    continue;
                };
                if allowed && let Err(e) = self.start(&tab, space, &config, Size::default()) {
                    eprintln!("could not restore tab {}: {}", tab.id, e.code());
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            eprintln!("restore skipped: {e}");
        }
    }

    fn info(&self, tab: Tab) -> TabInfo {
        let terminal = lock(&self.terminals).get(&tab.id).cloned();
        let exit = terminal.as_ref().and_then(|t| t.exit());
        let running = terminal.is_some() && exit.is_none();
        let state = match &terminal {
            Some(terminal) => terminal.state(),
            None => AgentState::Exited,
        };
        TabInfo {
            tab,
            running,
            exit_code: exit.flatten(),
            state,
        }
    }

    /// Keeps states current even when nobody is asking.
    pub fn tick(&self) {
        let terminals: Vec<_> = lock(&self.terminals)
            .iter()
            .map(|(id, t)| (*id, t.clone()))
            .collect();
        for (id, terminal) in terminals {
            terminal.tick();
            let state = terminal.state();
            let previous = lock(&self.states).insert(id, state);
            if previous != Some(state)
                && matches!(state, AgentState::Blocked | AgentState::Attention)
            {
                self.alert(id, state);
            }
        }
    }

    pub fn use_system_notifications(&self) {
        self.system_notifications.store(true, Ordering::Relaxed);
    }

    fn alert(&self, id: i64, state: AgentState) {
        let found = (|| -> Result<_> {
            let store = lock(&self.store);
            let tab = store.tab(id)?;
            let space = store.space(&tab.space_id.to_string())?;
            Ok((tab.agent, space.name))
        })();
        let (Ok((Some(agent), space)), Ok(config)) = (found, self.config()) else {
            return;
        };
        let what = if state == AgentState::Blocked {
            "needs your answer"
        } else {
            "finished or stopped"
        };
        notify::send(
            &config.notifications,
            self.system_notifications.load(Ordering::Relaxed),
            &format!("{} in {space} {what}", agent.as_str()),
        );
    }

    fn terminal(&self, id: i64) -> Result<Arc<Terminal>> {
        lock(&self.terminals)
            .get(&id)
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("tab {id} is not running")))
    }

    pub fn subscribe(&self, id: i64) -> Result<Receiver<Event>> {
        Ok(self.terminal(id)?.subscribe())
    }
}

/// The same bytes exist in the main work tree, so deleting it loses nothing.
fn is_copy(repo: &Path, worktree: &Path, relative: &str) -> bool {
    let read = |root: &Path| {
        let path = root.join(relative);
        path.symlink_metadata()
            .ok()
            .filter(|m| m.is_file() && m.len() <= 1024 * 1024)?;
        std::fs::read(path).ok()
    };
    read(worktree).is_some_and(|content| read(repo) == Some(content))
}

/// A commit, checkout or staging in the space counts as activity.
fn recently_modified(git: &Git, space: &Space, window: Duration) -> bool {
    let Ok(dir) = git.run(&space.path, ["rev-parse", "--absolute-git-dir"]) else {
        return true;
    };
    ["HEAD", "index", "logs/HEAD"].iter().any(|name| {
        std::fs::metadata(Path::new(dir.trim()).join(name))
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age < window))
    })
}

fn to_value(value: impl Serialize) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}
