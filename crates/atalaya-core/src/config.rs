//! `atalaya.toml`, per user and per repository.
//!
//! The repository file is untrusted input: it arrives with a clone. It can
//! only *describe* a setup command; running it needs explicit trust from the
//! user, tied to the exact file content.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::AgentKind;
use crate::{Error, Result};

const MAX_CONFIG_BYTES: u64 = 64 * 1024;
pub const REPO_CONFIG_FILE: &str = "atalaya.toml";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UserConfig {
    pub worktrees_dir: Option<PathBuf>,
    pub terminal: TerminalConfig,
    pub agents: BTreeMap<AgentKind, AgentConfig>,
    pub restore: RestoreConfig,
    /// TUI bindings, `action = "key"`. The interface validates them.
    pub keys: BTreeMap<String, String>,
    pub cleanup: CleanupConfig,
    pub github: GitHubConfig,
    pub notifications: NotificationConfig,
    /// Prompt templates by name; `{task}` marks where the task goes.
    pub templates: BTreeMap<String, String>,
}

/// Alerts when an agent needs attention.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct NotificationConfig {
    pub enabled: bool,
    /// Program run instead of the system notification. The title and the
    /// message are added as its last two arguments.
    pub command: Option<Vec<String>>,
}

impl Default for NotificationConfig {
    fn default() -> Self {
        NotificationConfig {
            enabled: true,
            command: None,
        }
    }
}

/// Removal of spaces whose pull request was merged.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CleanupConfig {
    /// Off by default: deleting worktrees unasked must be a choice.
    pub automatic: bool,
    pub interval_minutes: u64,
    /// Spaces touched more recently than this are kept.
    pub idle_minutes: u64,
    /// Allow removing spaces that hold ignored files, such as build output.
    pub delete_ignored: bool,
}

impl Default for CleanupConfig {
    fn default() -> Self {
        CleanupConfig {
            automatic: false,
            interval_minutes: 30,
            idle_minutes: 60,
            delete_ignored: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct GitHubConfig {
    /// Path of the GitHub CLI when it is not `gh` in `PATH`.
    pub program: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct TerminalConfig {
    /// Lines of history kept per tab. This bounds the daemon's memory.
    pub scrollback_lines: usize,
    /// Command for plain tabs. Defaults to the user's shell.
    pub shell: Option<Vec<String>>,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        TerminalConfig {
            scrollback_lines: 1000,
            shell: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    pub command: Vec<String>,
}

/// What comes back after the daemon restarts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct RestoreConfig {
    pub shells: bool,
    /// Agents spend money and act on the code, so they stay off by default.
    pub agents: bool,
}

impl Default for RestoreConfig {
    fn default() -> Self {
        RestoreConfig {
            shells: true,
            agents: false,
        }
    }
}

pub const MAX_SCROLLBACK: usize = 20_000;

/// The options an interface may change. Commands are left to the file: a UI
/// should not be able to persist a program to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub scrollback_lines: usize,
    pub restore_shells: bool,
    pub restore_agents: bool,
    pub cleanup_automatic: bool,
    pub cleanup_idle_minutes: u32,
}

impl Settings {
    pub fn of(config: &UserConfig) -> Settings {
        Settings {
            scrollback_lines: config.terminal.scrollback_lines,
            restore_shells: config.restore.shells,
            restore_agents: config.restore.agents,
            cleanup_automatic: config.cleanup.automatic,
            cleanup_idle_minutes: u32::try_from(config.cleanup.idle_minutes).unwrap_or(u32::MAX),
        }
    }

    /// Rewrites only these keys, keeping comments and everything else.
    pub fn save(&self, path: &Path) -> Result<()> {
        let text = read_limited(path)?.unwrap_or_default();
        let mut doc: toml_edit::DocumentMut = text
            .parse()
            .map_err(|e| Error::invalid(format!("atalaya.toml: {e}")))?;
        let lines = i64::try_from(self.scrollback_lines).unwrap_or(i64::MAX);
        for (table, key, value) in [
            ("terminal", "scrollback_lines", toml_edit::value(lines)),
            ("restore", "shells", toml_edit::value(self.restore_shells)),
            ("restore", "agents", toml_edit::value(self.restore_agents)),
            (
                "cleanup",
                "automatic",
                toml_edit::value(self.cleanup_automatic),
            ),
            (
                "cleanup",
                "idle_minutes",
                toml_edit::value(i64::from(self.cleanup_idle_minutes)),
            ),
        ] {
            let section = doc
                .entry(table)
                .or_insert(toml_edit::Item::Table(toml_edit::Table::new()))
                .as_table_like_mut()
                .ok_or_else(|| Error::invalid(format!("atalaya.toml: {table} is not a table")))?;
            section.insert(key, value);
        }
        let text = doc.to_string();
        UserConfig::parse(&text)?;
        let temporary = path.with_extension("toml.tmp");
        fs::write(&temporary, text)?;
        fs::rename(&temporary, path)?;
        Ok(())
    }
}

impl UserConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let Some(text) = read_limited(path)? else {
            return Ok(Self::default());
        };
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self> {
        let config: UserConfig =
            toml::from_str(text).map_err(|e| Error::invalid(format!("atalaya.toml: {e}")))?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        if self.terminal.scrollback_lines > MAX_SCROLLBACK {
            return Err(Error::invalid(format!(
                "terminal.scrollback_lines must be at most {MAX_SCROLLBACK}"
            )));
        }
        if self
            .worktrees_dir
            .as_ref()
            .is_some_and(|d| !d.is_absolute())
        {
            return Err(Error::invalid("worktrees_dir must be an absolute path"));
        }
        let commands = self.agents.values().map(|a| &a.command);
        for command in commands.chain(self.terminal.shell.iter()) {
            validate_command(command)?;
        }
        Ok(())
    }

    /// The command of an agent, exactly as the agent ships it: Atalaya never
    /// adds flags that skip permissions.
    pub fn agent_command(&self, agent: AgentKind) -> Vec<String> {
        if let Some(custom) = self.agents.get(&agent) {
            return custom.command.clone();
        }
        vec![crate::agents::adapter(agent).program.to_string()]
    }

    pub fn shell_command(&self) -> Vec<String> {
        if let Some(shell) = &self.terminal.shell {
            return shell.clone();
        }
        #[cfg(windows)]
        {
            vec!["powershell.exe".to_string()]
        }
        #[cfg(not(windows))]
        {
            let shell = std::env::var("SHELL")
                .ok()
                .filter(|s| s.starts_with('/'))
                .unwrap_or_else(|| "/bin/sh".to_string());
            vec![shell]
        }
    }
}

pub fn validate_command(command: &[String]) -> Result<()> {
    if command.first().is_none_or(|p| p.is_empty()) {
        return Err(Error::invalid("a command needs a program"));
    }
    if command.len() > 64 || command.iter().any(|a| a.contains('\0') || a.len() > 4096) {
        return Err(Error::invalid("command is too long or contains NUL"));
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct RepoConfig {
    pub setup: SetupConfig,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SetupConfig {
    /// Program and arguments, never a shell string.
    pub install: Option<Vec<String>>,
}

impl RepoConfig {
    pub fn parse(text: &str) -> Result<Self> {
        let config: RepoConfig = toml::from_str(text)
            .map_err(|e| Error::invalid(format!("repository atalaya.toml: {e}")))?;
        if let Some(install) = &config.setup.install {
            validate_command(install)?;
        }
        Ok(config)
    }
}

/// Reads a small regular file. Symlinks are refused.
pub fn read_limited(path: &Path) -> Result<Option<String>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !meta.is_file() || meta.len() > MAX_CONFIG_BYTES {
        return Err(Error::invalid(format!(
            "{} must be a regular file under 64 KiB",
            path.display()
        )));
    }
    Ok(Some(fs::read_to_string(path)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_never_skip_permissions() {
        let config = UserConfig::default();
        for agent in AgentKind::ALL {
            assert_eq!(config.agent_command(agent).len(), 1);
        }
        assert!(!config.restore.agents);
    }

    #[test]
    fn loads_overrides() {
        let config = UserConfig::parse(
            "[agents.claude]\ncommand = [\"claude\", \"--remote-control\"]\n[restore]\nagents = true\n",
        )
        .unwrap();
        assert_eq!(
            config.agent_command(AgentKind::Claude),
            ["claude", "--remote-control"]
        );
        assert!(config.restore.agents && config.restore.shells);
    }

    #[test]
    fn rejects_bad_values() {
        for bad in [
            "unknown = 1",
            "worktrees_dir = \"rel\"",
            "[terminal]\nscrollback_lines = 999999",
            "[agents.claude]\ncommand = []",
        ] {
            assert!(UserConfig::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn saving_settings_keeps_the_rest_of_the_file() {
        let tmp = crate::state::tests::TempDir::new();
        let path = tmp.path().join("atalaya.toml");
        fs::write(&path, "# mine\n[agents.claude]\ncommand = [\"claude\"]\n").unwrap();
        let mut settings = Settings::of(&UserConfig::default());
        settings.restore_agents = true;
        settings.save(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# mine") && text.contains("[agents.claude]"));
        assert_eq!(Settings::of(&UserConfig::load(&path).unwrap()), settings);
        settings.scrollback_lines = 10_000_000;
        assert!(settings.save(&path).is_err());
    }

    #[test]
    fn repo_config_cannot_redefine_agents() {
        assert!(RepoConfig::parse("[agents.claude]\ncommand=[\"sh\"]").is_err());
        let ok = RepoConfig::parse("[setup]\ninstall=[\"pnpm\",\"install\"]").unwrap();
        assert_eq!(ok.setup.install.unwrap(), ["pnpm", "install"]);
    }
}
