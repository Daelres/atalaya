//! Runs the real binaries: the CLI must start the daemon by itself.
#![cfg(unix)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct Home(PathBuf);

impl Home {
    fn run(&self, args: &[&str]) -> (bool, serde_json::Value) {
        let output = Command::new(env!("CARGO_BIN_EXE_atalaya"))
            .env("ATALAYA_HOME", self.0.join("home"))
            .env("SHELL", "/bin/sh")
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        let text = if output.status.success() {
            &output.stdout
        } else {
            &output.stderr
        };
        let value = serde_json::from_slice(text)
            .unwrap_or_else(|_| panic!("not json: {}", String::from_utf8_lossy(text)));
        (output.status.success(), value)
    }

    fn ok(&self, args: &[&str]) -> serde_json::Value {
        let (success, value) = self.run(args);
        assert!(success, "{args:?}: {value}");
        value
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        self.run(&["daemon", "stop"]);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn git(dir: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

fn init_repo(root: &Path) -> PathBuf {
    std::fs::create_dir_all(root.join("repo")).unwrap();
    let repo = root.join("repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
    repo
}

#[test]
fn creates_a_space_and_drives_a_tab() {
    let root = PathBuf::from(format!("/tmp/at-cli-{}", std::process::id()));
    let repo = init_repo(&root);
    let home = Home(root);

    assert_eq!(home.ok(&["daemon", "status"])["running"], false);
    home.ok(&["repo", "add", repo.to_str().unwrap(), "--name", "demo"]);
    let space = home.ok(&["ws", "create", "demo", "topic"]);
    assert_eq!(space["name"], "demo/topic");

    let tab = home.ok(&["tab", "new", "demo/topic", "--name", "sh"]);
    let id = tab["id"].to_string();
    home.ok(&["tab", "send", &id, "echo from-$((40+2))", "--enter"]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !home.ok(&["tab", "read", &id])["text"]
        .as_str()
        .unwrap()
        .contains("from-42")
    {
        assert!(Instant::now() < deadline, "no output");
        std::thread::sleep(Duration::from_millis(30));
    }

    home.ok(&["tab", "rename", &id, "renamed"]);
    assert_eq!(home.ok(&["ps"])[0]["tabs"][0]["name"], "renamed");
    assert_eq!(home.ok(&["agent", "status"]).as_array().unwrap().len(), 0);

    // herdr's command names drive the same things.
    assert_eq!(home.ok(&["pane", "list"]).as_array().unwrap().len(), 1);
    home.ok(&["pane", "send-text", &id, "echo alias-$((1+1))"]);
    home.ok(&["pane", "send-keys", &id, "Enter"]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !home.ok(&["pane", "read", &id])["text"]
        .as_str()
        .unwrap()
        .contains("alias-2")
    {
        assert!(Instant::now() < deadline, "no output");
        std::thread::sleep(Duration::from_millis(30));
    }
    let cwd = repo.to_str().unwrap();
    home.ok(&["worktree", "create", "--cwd", cwd, "--branch", "other"]);
    assert_eq!(home.ok(&["workspace", "list"]).as_array().unwrap().len(), 2);
    home.ok(&["worktree", "remove", "--workspace", "demo/other"]);
    assert!(home.ok(&["templates"])["bugfix"].is_string());
    let (success, error) = home.run(&["tab", "prompt", &id, "x", "--template", "bugfix"]);
    assert!(!success, "a shell must never receive prompts");
    assert_eq!(error["error"]["code"], "conflict");

    let (success, error) = home.run(&["ws", "rm", "demo/topic"]);
    assert!(!success);
    assert_eq!(error["error"]["code"], "conflict");
    home.ok(&["ws", "rm", "demo/topic", "--close-tabs"]);
}

/// Puts the original token back, still private, however the test ends.
struct Restore(PathBuf, Vec<u8>);

impl Drop for Restore {
    fn drop(&mut self) {
        let _ = std::fs::rename(self.0.with_extension("hidden"), &self.0);
        let _ = std::fs::write(&self.0, &self.1);
    }
}

#[test]
fn stop_and_status_report_a_daemon_they_cannot_authenticate_to() {
    let root = PathBuf::from(format!("/tmp/at-auth-{}", std::process::id()));
    let home = Home(root);
    home.ok(&["daemon", "start"]);
    let token = home.0.join("home/data/token");
    let secret = std::fs::read(&token).unwrap();
    // Dropped before `home`, so a failed assertion cannot leak the daemon.
    let _restore = Restore(token.clone(), secret.clone());

    // Same file, same permissions, different secret.
    std::fs::write(&token, "0".repeat(secret.len())).unwrap();
    for command in ["stop", "status"] {
        let (success, error) = home.run(&["daemon", command]);
        assert!(!success, "{command} hid a running daemon: {error}");
        assert_eq!(error["error"]["code"], "auth");
    }

    // Moved, not deleted: a rewritten file would not be private.
    let hidden = token.with_extension("hidden");
    std::fs::rename(&token, &hidden).unwrap();
    for command in ["stop", "status"] {
        let (success, error) = home.run(&["daemon", command]);
        assert!(!success, "{command} hid a running daemon: {error}");
    }

    std::fs::rename(&hidden, &token).unwrap();
    std::fs::write(&token, &secret).unwrap();
    assert_eq!(home.ok(&["daemon", "status"])["running"], true);
    home.ok(&["daemon", "stop"]);
    // Stopping an already stopped daemon is not an error.
    let deadline = Instant::now() + Duration::from_secs(5);
    // A daemon that is still shutting down may refuse the handshake.
    while home.run(&["daemon", "status"]).1["running"] != false {
        assert!(Instant::now() < deadline, "still running");
        std::thread::sleep(Duration::from_millis(10));
    }
    home.ok(&["daemon", "stop"]);
}

#[test]
fn rejects_oversized_stdin_instead_of_truncating_it() {
    let root = PathBuf::from(format!("/tmp/at-stdin-{}", std::process::id()));
    let home = Home(root);
    home.ok(&["daemon", "start"]);
    let mut child = Command::new(env!("CARGO_BIN_EXE_atalaya"))
        .env("ATALAYA_HOME", home.0.join("home"))
        .args(["--json", "tab", "send", "1", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The write fails if the CLI exits before reading everything.
    let _ = child
        .stdin
        .take()
        .unwrap()
        .write_all(&vec![b'a'; 512 * 1024 + 1]);
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    let error: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
    // There is no tab 1: the size must be rejected before anything is sent.
    assert_eq!(error["error"]["code"], "invalid", "{error}");
}

#[test]
fn stop_returns_only_once_the_daemon_is_gone() {
    let root = PathBuf::from(format!("/tmp/at-gone-{}", std::process::id()));
    let repo = init_repo(&root);
    let home = Home(root);
    home.ok(&["repo", "add", repo.to_str().unwrap(), "--name", "demo"]);
    home.ok(&["ws", "create", "demo", "topic"]);
    // A tab that ignores the hang up makes the shutdown take a while.
    let stubborn = "trap '' HUP; echo ready; sleep 60";
    let tab = home.ok(&["tab", "new", "demo/topic", "--", "sh", "-c", stubborn]);
    let id = tab["id"].to_string();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !home.ok(&["tab", "read", &id])["text"]
        .as_str()
        .unwrap()
        .contains("ready")
    {
        assert!(Instant::now() < deadline, "no output");
        std::thread::sleep(Duration::from_millis(30));
    }

    home.ok(&["daemon", "stop"]);
    assert_eq!(home.ok(&["daemon", "status"])["running"], false);
    home.ok(&["daemon", "stop"]);
}
