//! What each request does.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use atalaya_core::config::{UserConfig, validate_command};
use atalaya_core::git::Git;
use atalaya_core::model::*;
use atalaya_core::paths::{Paths, private_dir};
use atalaya_core::protocol::{Event, Request, Size, decode};
use atalaya_core::state::Store;
use atalaya_core::{Error, Result, directory_name, names};
use serde::Serialize;
use serde_json::{Value, json};

use crate::terminal::{Spawn, Terminal, lock};

pub struct Service {
    paths: Paths,
    git: Git,
    store: Mutex<Store>,
    terminals: Mutex<HashMap<i64, Arc<Terminal>>>,
    /// Serializes changes to worktrees and tabs so checks stay true.
    changes: Mutex<()>,
}

impl Service {
    pub fn new(paths: Paths) -> Result<Self> {
        Ok(Service {
            git: Git::discover()?,
            store: Mutex::new(Store::open(&paths.database())?),
            terminals: Mutex::default(),
            changes: Mutex::default(),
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
        self.git.add_worktree(&repo.path, &path, branch, base)?;
        let path = path.canonicalize()?;
        let added = lock(&self.store).add_space(&repo.name, &name, branch, &path, base);
        match added {
            Ok(space) => Ok(SpaceInfo {
                space,
                tabs: Vec::new(),
            }),
            Err(e) => {
                let _ = self.git.remove_worktree(&repo.path, &path);
                Err(e)
            }
        }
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
        let terminals: Vec<_> = lock(&self.terminals).values().cloned().collect();
        for terminal in terminals {
            terminal.tick();
        }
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

fn to_value(value: impl Serialize) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}
