//! Runs the real binaries: the CLI must start the daemon by itself.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;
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

#[test]
fn creates_a_space_and_drives_a_tab() {
    let root = PathBuf::from(format!("/tmp/at-cli-{}", std::process::id()));
    std::fs::create_dir_all(root.join("repo")).unwrap();
    let repo = root.join("repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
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
