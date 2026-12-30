//! End to end over the real socket, with real git and a real PTY.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use atalaya_core::client::Client;
use atalaya_core::model::*;
use atalaya_core::paths::{Paths, random_hex};
use atalaya_core::protocol::*;
use atalaya_core::transport;
use atalaya_daemon::Daemon;

struct Harness {
    root: PathBuf,
    paths: Paths,
    daemon: Option<JoinHandle<()>>,
}

impl Harness {
    fn new() -> Self {
        // Short on purpose: Unix socket paths are limited to about 100 bytes.
        let root = PathBuf::from("/tmp").join(format!("at-{}", random_hex(6).unwrap()));
        std::fs::create_dir_all(&root).unwrap();
        let paths = Paths::under(root.join("home"));
        paths.ensure().unwrap();
        std::fs::write(
            paths.user_config(),
            "[terminal]\nshell = [\"/bin/sh\"]\nscrollback_lines = 200\n",
        )
        .unwrap();
        let mut harness = Harness {
            root,
            paths,
            daemon: None,
        };
        harness.start();
        harness
    }

    fn start(&mut self) {
        let daemon = Daemon::new(self.paths.clone()).unwrap();
        self.daemon = Some(thread::spawn(move || daemon.serve().unwrap()));
    }

    fn stop(&mut self) {
        if let Some(handle) = self.daemon.take() {
            self.client().call::<()>(Request::Shutdown).unwrap();
            handle.join().unwrap();
        }
    }

    fn client(&self) -> Client {
        Client::connect(&self.paths).unwrap()
    }

    fn repo(&self) -> PathBuf {
        let repo = self.root.join("repo");
        std::fs::create_dir(&repo).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@example.invalid"],
            &["config", "commit.gpgsign", "false"],
            &["commit", "-q", "--allow-empty", "-m", "init"],
        ] {
            git(&repo, args);
        }
        repo
    }

    fn space(&self) -> SpaceInfo {
        let repo = self.repo();
        let mut client = self.client();
        client
            .call::<Repo>(Request::RepoAdd {
                path: repo,
                name: Some("demo".into()),
            })
            .unwrap();
        client
            .call(Request::SpaceCreate {
                repo: "demo".into(),
                branch: "feature/x".into(),
                base: None,
            })
            .unwrap()
    }

    fn tab(&self, space: &str, command: Option<Vec<String>>) -> TabInfo {
        self.client()
            .call(Request::TabNew {
                space: space.into(),
                name: None,
                agent: None,
                command,
                size: Some(Size { rows: 10, cols: 80 }),
            })
            .unwrap()
    }

    fn read(&self, tab: i64, lines: usize) -> String {
        let value: serde_json::Value = self
            .client()
            .call(Request::TabRead {
                tab,
                lines: Some(lines),
            })
            .unwrap();
        value["text"].as_str().unwrap().to_string()
    }

    fn send(&self, tab: i64, text: &str) {
        self.client()
            .call::<()>(Request::TabSend {
                tab,
                data: encode(text.as_bytes()),
            })
            .unwrap();
    }

    fn wait_for(&self, tab: i64, needle: &str) -> String {
        eventually(|| {
            let text = self.read(tab, 500);
            text.contains(needle).then_some(text)
        })
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        if !thread::panicking() {
            self.stop();
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn eventually<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out");
        thread::sleep(Duration::from_millis(20));
    }
}

fn alive(pid: &str) -> bool {
    Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[test]
fn rejects_clients_without_the_secret() {
    let harness = Harness::new();

    let wrong = transport::connect(&harness.paths).unwrap();
    let error = Client::handshake(wrong, b"not the secret").err().unwrap();
    assert_eq!(error.code(), "auth");

    // A request without a handshake is dropped unanswered.
    let mut raw = transport::connect(&harness.paths).unwrap();
    raw.write_all(b"{\"id\":1,\"method\":\"space_list\"}\n")
        .unwrap();
    let mut line = String::new();
    let read = BufReader::new(raw).read_line(&mut line).unwrap_or(0);
    assert_eq!((read, line.as_str()), (0, ""));

    // A forged proof does not open the session either.
    let mut reader = BufReader::new(transport::connect(&harness.paths).unwrap());
    let hello = ClientHello {
        proto_min: 1,
        proto_max: 1,
        nonce: "a".repeat(64),
    };
    write_message(reader.get_mut(), &hello).unwrap();
    let _: ServerHello = read_message(&mut reader, MAX_RESPONSE).unwrap();
    write_message(
        reader.get_mut(),
        &ClientAuth {
            mac: "00".repeat(32),
        },
    )
    .unwrap();
    assert!(read_frame(&mut reader, MAX_RESPONSE).unwrap().is_none());
}

#[test]
fn reports_incompatible_protocol_versions() {
    let harness = Harness::new();
    let mut reader = BufReader::new(transport::connect(&harness.paths).unwrap());
    let hello = ClientHello {
        proto_min: 9,
        proto_max: 9,
        nonce: "a".repeat(64),
    };
    write_message(reader.get_mut(), &hello).unwrap();
    let error: ErrorBody = read_message(&mut reader, MAX_RESPONSE).unwrap();
    assert_eq!(error.code, "unsupported_version");
}

#[test]
fn a_space_runs_tabs_and_is_protected() {
    let harness = Harness::new();
    let space = harness.space();
    assert_eq!(space.space.name, "demo/feature-x");
    let tab = harness.tab("demo/feature-x", None);
    assert!(tab.running);

    harness.send(tab.tab.id, "echo tab=$ATALAYA_TAB_ID; pwd\r");
    let text = harness.wait_for(tab.tab.id, &format!("tab={}", tab.tab.id));
    assert!(!text.contains('\x1b'), "read returns plain text");

    let mut client = harness.client();
    let remove = |client: &mut Client, close_tabs| {
        client.call::<()>(Request::SpaceRemove {
            space: "demo/feature-x".into(),
            close_tabs,
        })
    };
    assert_eq!(remove(&mut client, false).unwrap_err().code(), "conflict");
    std::fs::write(space.space.path.join("wip"), "x").unwrap();
    assert_eq!(remove(&mut client, true).unwrap_err().code(), "conflict");
    let tabs: Vec<TabInfo> = client.call(Request::TabList).unwrap();
    assert!(tabs[0].running, "a refused removal changes nothing");

    std::fs::remove_file(space.space.path.join("wip")).unwrap();
    remove(&mut client, true).unwrap();
    assert!(!space.space.path.exists());
}

#[test]
fn closing_a_tab_leaves_no_processes_and_history_is_bounded() {
    let harness = Harness::new();
    harness.space();
    let tab = harness.tab("demo/feature-x", None).tab.id;

    // Its own job, ignoring hang ups: the worst case for orphans.
    harness.send(tab, "(trap '' HUP; exec sleep 300) & echo child=$!\r");
    let pid = eventually(|| {
        // A late prompt can share the line, and the echoed command has no digits.
        harness.read(tab, 0).lines().find_map(|line| {
            let digits: String = line
                .split_once("child=")?
                .1
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            (!digits.is_empty()).then_some(digits)
        })
    });
    assert!(alive(&pid));

    harness.send(
        tab,
        "i=0; while [ $i -lt 2000 ]; do echo line$i; i=$((i+1)); done\r",
    );
    let text = harness.wait_for(tab, "line1999");
    assert!(text.lines().count() <= 210, "200 history lines plus screen");
    assert!(!text.contains("line100\n"));

    harness
        .client()
        .call::<()>(Request::TabClose { tab })
        .unwrap();
    eventually(|| (!alive(&pid)).then_some(()));
}

#[test]
fn attach_replays_the_screen_and_reports_the_exit() {
    let harness = Harness::new();
    harness.space();
    let tab = harness.tab("demo/feature-x", None).tab.id;
    harness.send(tab, "echo before-attach\r");
    harness.wait_for(tab, "before-attach");

    let mut events = harness.client().attach(tab).unwrap();
    let Some(Ok(Event::Snapshot { data, .. })) = events.next() else {
        panic!("snapshot first");
    };
    assert!(String::from_utf8_lossy(&decode(&data).unwrap()).contains("before-attach"));

    harness.send(tab, "exit 7\r");
    let code = events
        .find_map(|e| match e.unwrap() {
            Event::Exit { code } => Some(code),
            _ => None,
        })
        .unwrap();
    assert_eq!(code, Some(7));
}

#[test]
fn a_restart_restores_shells_but_not_commands() {
    let mut harness = Harness::new();
    harness.space();
    let shell = harness.tab("demo/feature-x", None).tab.id;
    let custom = harness
        .tab(
            "demo/feature-x",
            Some(vec!["/bin/sleep".into(), "300".into()]),
        )
        .tab
        .id;

    harness.stop();
    harness.start();

    let tabs: Vec<TabInfo> = harness.client().call(Request::TabList).unwrap();
    let running = |id| tabs.iter().find(|t| t.tab.id == id).unwrap().running;
    assert!(running(shell));
    assert!(
        !running(custom),
        "arbitrary commands never rerun on their own"
    );
}

#[test]
fn only_one_daemon_per_data_directory() {
    let harness = Harness::new();
    assert_eq!(
        Daemon::new(harness.paths.clone()).err().unwrap().code(),
        "conflict"
    );
}

/// A stand-in for an agent: asks a question, then works, then goes quiet.
const FAKE_AGENT: &str = "#!/bin/sh
echo 'Do you want to proceed? (y/n)'
read answer
printf '\\033[2J\\033[H'
echo 'esc to interrupt'
sleep 3
printf '\\033[2J\\033[Hdone\\n'
sleep 300
";

fn fake_agent_config(harness: &Harness, restore: bool) {
    use std::os::unix::fs::PermissionsExt;
    let script = harness.root.join("fake-agent");
    std::fs::write(&script, FAKE_AGENT).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        harness.paths.user_config(),
        format!(
            "[agents.claude]\ncommand = [{:?}]\n[restore]\nagents = {restore}\n",
            script.to_str().unwrap()
        ),
    )
    .unwrap();
}

fn agent_tab(harness: &Harness) -> TabInfo {
    harness
        .client()
        .call(Request::TabNew {
            space: "demo/feature-x".into(),
            name: None,
            agent: Some(AgentKind::Claude),
            command: None,
            size: None,
        })
        .unwrap()
}

fn wait_state(harness: &Harness, tab: i64, state: AgentState) {
    eventually(|| {
        let tabs: Vec<TabInfo> = harness.client().call(Request::TabList).unwrap();
        tabs.iter()
            .any(|t| t.tab.id == tab && t.state == state)
            .then_some(())
    });
}

#[test]
fn agent_states_follow_output_and_hooks() {
    let harness = Harness::new();
    fake_agent_config(&harness, false);
    harness.space();
    let tab = agent_tab(&harness).tab.id;

    wait_state(&harness, tab, AgentState::Blocked);
    harness.send(tab, "y\r");
    wait_state(&harness, tab, AgentState::Working);
    wait_state(&harness, tab, AgentState::Attention);

    harness
        .client()
        .call::<()>(Request::AgentHook {
            tab,
            state: AgentState::Blocked,
        })
        .unwrap();
    wait_state(&harness, tab, AgentState::Blocked);
}

#[test]
fn agents_only_restart_when_configured() {
    for restore in [false, true] {
        let mut harness = Harness::new();
        fake_agent_config(&harness, restore);
        harness.space();
        let tab = agent_tab(&harness).tab.id;
        harness.stop();
        harness.start();
        let tabs: Vec<TabInfo> = harness.client().call(Request::TabList).unwrap();
        assert_eq!(
            tabs.iter().find(|t| t.tab.id == tab).unwrap().running,
            restore
        );
    }
}

fn script(path: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn setup_runs_only_after_trusting_the_exact_file() {
    let harness = Harness::new();
    let repo = harness.repo();
    std::fs::write(
        repo.join("atalaya.toml"),
        "[setup]\ninstall = [\"/usr/bin/touch\", \"installed\"]\n",
    )
    .unwrap();
    git(&repo, &["add", "atalaya.toml"]);
    git(&repo, &["commit", "-qm", "setup"]);
    std::fs::write(repo.join(".worktreeinclude"), "local.env\n").unwrap();
    std::fs::write(repo.join("local.env"), "A=1").unwrap();
    let mut client = harness.client();
    client
        .call::<Repo>(Request::RepoAdd {
            path: repo,
            name: Some("demo".into()),
        })
        .unwrap();
    let create = |client: &mut Client, branch: &str| -> SpaceInfo {
        client
            .call(Request::SpaceCreate {
                repo: "demo".into(),
                branch: branch.into(),
                base: None,
            })
            .unwrap()
    };

    let first = create(&mut client, "one");
    assert!(first.tabs.is_empty());
    assert!(first.notes.iter().any(|n| n.contains("repo trust demo")));
    assert!(first.space.path.join("local.env").exists());
    assert!(!first.space.path.join("installed").exists());

    let trust = |client: &mut Client, hash: &str| {
        client.call::<()>(Request::RepoTrust {
            name: "demo".into(),
            hash: hash.into(),
        })
    };
    assert_eq!(trust(&mut client, "stale").unwrap_err().code(), "conflict");
    let setup: Option<Setup> = client
        .call(Request::RepoSetup {
            name: "demo".into(),
        })
        .unwrap();
    trust(&mut client, &setup.unwrap().hash).unwrap();

    let second = create(&mut client, "two");
    assert_eq!(second.tabs[0].tab.name, "setup");
    eventually(|| second.space.path.join("installed").exists().then_some(()));
}

#[test]
fn cleanup_removes_only_merged_and_unused_spaces() {
    let harness = Harness::new();
    let space = harness.space();
    let head = Command::new("git")
        .arg("-C")
        .arg(&space.space.path)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    let head = String::from_utf8(head.stdout).unwrap().trim().to_string();
    let gh = harness.root.join("fake-gh");
    let state = harness.root.join("pr-state");
    script(
        &gh,
        &format!(
            "#!/bin/sh
case \"$1 $2\" in
  'pr view') printf '{{\"number\":1,\"title\":\"t\",\"url\":\"u\",\"state\":\"%s\",\"baseRefName\":\"main\",\"headRefOid\":\"{head}\"}}' \"$(cat '{}')\" ;;
  'pr list') echo '[]' ;;
  'repo view') echo '{{\"defaultBranchRef\":{{\"name\":\"main\"}}}}' ;;
esac
",
            state.display()
        ),
    );
    std::fs::write(
        harness.paths.user_config(),
        format!(
            "[terminal]\nshell = [\"/bin/sh\"]\n[cleanup]\nidle_minutes = 0\n[github]\nprogram = {:?}\n",
            gh.to_str().unwrap()
        ),
    )
    .unwrap();
    let clean = |dry_run| -> Vec<atalaya_core::cleanup::CleanItem> {
        harness
            .client()
            .call(Request::SpaceClean { dry_run })
            .unwrap()
    };

    std::fs::write(&state, "OPEN").unwrap();
    assert_eq!(clean(false)[0].action, "kept");

    std::fs::write(&state, "MERGED").unwrap();
    let tab = harness.tab("demo/feature-x", None).tab.id;
    harness.send(tab, "sleep 30\r");
    eventually(|| {
        (clean(true)[0].reason.as_deref() == Some("a process is running in it")).then_some(())
    });
    harness.send(tab, "\x03");
    eventually(|| (clean(true)[0].action == "would_remove").then_some(()));
    assert!(space.space.path.exists(), "a dry run removes nothing");

    assert_eq!(clean(false)[0].action, "removed");
    assert!(!space.space.path.exists());
}

#[test]
fn review_comments_reach_agents_but_never_shells_or_prompts() {
    let harness = Harness::new();
    fake_agent_config(&harness, false);
    harness.space();
    let shell = harness.tab("demo/feature-x", None).tab.id;
    let agent = agent_tab(&harness).tab.id;
    let comment = |tab| {
        harness.client().call::<()>(Request::TabComment {
            tab,
            file: "src/a.rs".into(),
            line: 2,
            comment: "rename this".into(),
        })
    };
    assert_eq!(comment(shell).unwrap_err().code(), "conflict");
    wait_state(&harness, agent, AgentState::Blocked);
    assert_eq!(comment(agent).unwrap_err().code(), "conflict");
    harness.send(agent, "y\r");
    wait_state(&harness, agent, AgentState::Attention);
    comment(agent).unwrap();
    harness.wait_for(agent, "Review comment on src/a.rs line 2: rename this");
}

#[test]
fn a_state_change_notifies_once_and_prompts_reach_the_agent() {
    let harness = Harness::new();
    fake_agent_config(&harness, false);
    let log = harness.root.join("alerts");
    let notifier = harness.root.join("notifier");
    script(
        &notifier,
        &format!("#!/bin/sh\necho \"$1: $2\" >> '{}'\n", log.display()),
    );
    let mut config = std::fs::read_to_string(harness.paths.user_config()).unwrap();
    config.push_str(&format!(
        "[notifications]\ncommand = [{:?}]\n",
        notifier.to_str().unwrap()
    ));
    std::fs::write(harness.paths.user_config(), config).unwrap();
    harness.space();
    let agent = agent_tab(&harness).tab.id;
    let alerts = || std::fs::read_to_string(&log).unwrap_or_default();
    eventually(|| (!alerts().is_empty()).then_some(()));
    // Several monitor ticks later it is still a single alert.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        alerts(),
        "Atalaya: claude in demo/feature-x needs your answer\n"
    );

    harness.send(agent, "y\r");
    wait_state(&harness, agent, AgentState::Attention);
    harness
        .client()
        .call::<()>(Request::TabPrompt {
            tab: agent,
            text: "add\ntests\x03".into(),
        })
        .unwrap();
    harness.wait_for(agent, "add tests");
}
