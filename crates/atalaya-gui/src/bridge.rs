//! What the web view may ask for. It forwards requests to the daemon, so no
//! logic is duplicated here; it only narrows them.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use atalaya_core::client::Client;
use atalaya_core::config::{Settings, UserConfig};
use atalaya_core::paths::Paths;
use atalaya_core::protocol::{Event, Request};
use atalaya_core::{Error, Result};
use serde_json::Value;

/// Requests the interface needs. Anything else stays in the CLI: stopping the
/// daemon, hooks, raw attach, trusting a setup command and running a command
/// of the caller's choosing.
fn allowed(request: &Request) -> bool {
    match request {
        Request::TabNew { command, .. } => command.is_none(),
        Request::Ping
        | Request::RepoAdd { .. }
        | Request::RepoList
        | Request::RepoRemove { .. }
        | Request::SpacePr { .. }
        | Request::SpaceDiff { .. }
        | Request::SpaceClean { .. }
        | Request::SpaceCreate { .. }
        | Request::SpaceList
        | Request::SpaceRemove { .. }
        | Request::TabList
        | Request::TabRename { .. }
        | Request::TabSend { .. }
        | Request::TabResize { .. }
        | Request::TabStart { .. }
        | Request::TabClose { .. }
        | Request::TabComment { .. } => true,
        Request::RepoSetup { .. }
        | Request::RepoTrust { .. }
        | Request::TabRead { .. }
        | Request::AgentHook { .. }
        | Request::TabPrompt { .. }
        | Request::TabAttach { .. }
        | Request::Shutdown => false,
    }
}

pub struct Bridge {
    paths: Paths,
    viewers: Mutex<HashMap<u64, Arc<AtomicBool>>>,
    next_viewer: AtomicU64,
}

impl Bridge {
    pub fn new(paths: Paths) -> Self {
        Bridge {
            paths,
            viewers: Mutex::new(HashMap::new()),
            next_viewer: AtomicU64::new(1),
        }
    }

    pub fn api(&self, request: Value) -> Result<Value> {
        let request: Request = serde_json::from_value(request)?;
        if !allowed(&request) {
            return Err(Error::invalid("not available in this interface"));
        }
        Client::connect_or_start(&self.paths)?.call(request)
    }

    pub fn settings(&self) -> Result<Settings> {
        Ok(Settings::of(&UserConfig::load(&self.paths.user_config())?))
    }

    pub fn save_settings(&self, settings: Settings) -> Result<()> {
        self.paths.ensure()?;
        settings.save(&self.paths.user_config())
    }

    /// Streams a tab to `send` until it exits, `send` fails or `detach`.
    pub fn attach(&self, tab: i64, send: impl Fn(Event) -> bool + Send + 'static) -> Result<u64> {
        let events = Client::connect_or_start(&self.paths)?.attach(tab)?;
        let id = self.next_viewer.fetch_add(1, Ordering::Relaxed);
        let cancelled = Arc::new(AtomicBool::new(false));
        self.lock().insert(id, cancelled.clone());
        thread::spawn(move || {
            // The daemon pings every few seconds, so cancellation is noticed.
            for event in events {
                let Ok(event) = event else { break };
                if cancelled.load(Ordering::Relaxed) {
                    break;
                }
                let ended = matches!(event, Event::Exit { .. });
                if !send(event) || ended {
                    break;
                }
            }
        });
        Ok(id)
    }

    pub fn detach(&self, viewer: u64) {
        if let Some(cancelled) = self.lock().remove(&viewer) {
            cancelled.store(true, Ordering::Relaxed);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Arc<AtomicBool>>> {
        self.viewers.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use atalaya_core::protocol::{decode, encode};
    use atalaya_daemon::Daemon;
    use serde_json::json;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[test]
    fn dangerous_requests_are_not_reachable_from_the_window() {
        let bridge = Bridge::new(Paths::under("/nonexistent".into()));
        for request in [
            json!({"method": "shutdown"}),
            json!({"method": "repo_trust", "params": {"name": "r", "hash": "h"}}),
            json!({"method": "agent_hook", "params": {"tab": 1, "state": "working"}}),
            json!({"method": "tab_attach", "params": {"tab": 1}}),
            json!({"method": "tab_new", "params": {"space": "s", "command": ["sh", "-c", "id"]}}),
        ] {
            let error = bridge.api(request.clone()).unwrap_err();
            assert_eq!(error.code(), "invalid", "{request}");
        }
    }

    #[test]
    fn a_terminal_streams_to_the_window_until_detached() {
        let root = std::path::PathBuf::from(format!("/tmp/atg-{}", std::process::id()));
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        for args in [
            vec!["init", "-qb", "main"],
            vec![
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "i",
                "--allow-empty",
            ],
        ] {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .status()
                .unwrap()
                .success();
            assert!(ok);
        }
        let paths = Paths::under(root.join("home"));
        let daemon = Daemon::new(paths.clone()).unwrap();
        let server = thread::spawn(move || daemon.serve());
        std::fs::write(paths.user_config(), "[terminal]\nshell = [\"/bin/sh\"]\n").unwrap();
        let bridge = Bridge::new(paths.clone());

        bridge
            .api(json!({"method": "repo_add", "params": {"path": repo, "name": "demo"}}))
            .unwrap();
        bridge
            .api(json!({"method": "space_create", "params": {"repo": "demo", "branch": "x"}}))
            .unwrap();
        let tab = bridge
            .api(json!({"method": "tab_new", "params": {"space": "demo/x"}}))
            .unwrap()["id"]
            .as_i64()
            .unwrap();
        let (sender, events) = mpsc::channel();
        let viewer = bridge
            .attach(tab, move |event| sender.send(event).is_ok())
            .unwrap();
        bridge
            .api(json!({"method": "tab_send",
                        "params": {"tab": tab, "data": encode(b"echo br''idge\r")}}))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut seen = String::new();
        while !seen.contains("bridge") {
            assert!(Instant::now() < deadline, "{seen}");
            if let Ok(Event::Output { data } | Event::Snapshot { data, .. }) =
                events.recv_timeout(Duration::from_millis(100))
            {
                seen.push_str(&String::from_utf8_lossy(&decode(&data).unwrap()));
            }
        }
        bridge.detach(viewer);
        // The sender is dropped once the reader notices.
        while events.recv_timeout(Duration::from_secs(10)).is_ok() {}
        assert!(bridge.lock().is_empty());

        Client::connect(&paths)
            .unwrap()
            .call::<()>(Request::Shutdown)
            .unwrap();
        server.join().unwrap().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
