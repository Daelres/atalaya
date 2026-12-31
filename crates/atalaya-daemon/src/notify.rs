//! Alerts. The text names the agent and the space and nothing from the screen.

use std::process::{Command, Stdio};
use std::thread;

use atalaya_core::config::{NotificationConfig, validate_command};
use atalaya_core::{Result, exec};

const TITLE: &str = "Atalaya";

/// `system` is false for embedded daemons, which only run a configured command.
pub fn send(config: &NotificationConfig, system: bool, body: &str) {
    if !config.enabled {
        return;
    }
    let command = match &config.command {
        Some(command) => custom(command, body).map(Some),
        None if system => native(body),
        None => return,
    };
    match command {
        Ok(Some(mut command)) => {
            command.stdin(Stdio::null()).stdout(Stdio::null());
            match command.spawn() {
                // Reap it without delaying the monitor.
                Ok(mut child) => drop(thread::spawn(move || child.wait())),
                Err(e) => eprintln!("notification failed: {e}"),
            }
        }
        Ok(None) => {}
        Err(e) => eprintln!("notification failed: {}", e.code()),
    }
}

fn custom(command: &[String], body: &str) -> Result<Command> {
    validate_command(command)?;
    let mut process = Command::new(exec::resolve(&command[0])?);
    process.args(&command[1..]).args([TITLE, body]);
    Ok(process)
}

/// The text travels as arguments, never inside a script.
fn native(body: &str) -> Result<Option<Command>> {
    if cfg!(target_os = "macos") {
        let mut command = Command::new("/usr/bin/osascript");
        command.args([
            "-e",
            "on run argv",
            "-e",
            "display notification (item 1 of argv) with title (item 2 of argv)",
            "-e",
            "end run",
            "--",
            body,
            TITLE,
        ]);
        Ok(Some(command))
    } else if cfg!(target_os = "linux") {
        let mut command = Command::new(exec::resolve("notify-send")?);
        command.args(["--app-name", TITLE, "--", TITLE, body]);
        Ok(Some(command))
    } else {
        Ok(None)
    }
}
