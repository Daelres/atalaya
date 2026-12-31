use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentKind {
    Claude,
    Codex,
    Gemini,
    /// Google's `agy`, grouped with Gemini.
    Antigravity,
}

impl AgentKind {
    pub const ALL: [AgentKind; 4] = [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Gemini,
        AgentKind::Antigravity,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex",
            AgentKind::Gemini => "gemini",
            AgentKind::Antigravity => "antigravity",
        }
    }
}

impl std::str::FromStr for AgentKind {
    type Err = crate::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "claude" => Ok(AgentKind::Claude),
            "codex" | "gpt" => Ok(AgentKind::Codex),
            "gemini" => Ok(AgentKind::Gemini),
            "antigravity" | "agy" => Ok(AgentKind::Antigravity),
            other => Err(crate::Error::invalid(format!(
                "unknown agent {other:?}: claude, codex, gemini or antigravity"
            ))),
        }
    }
}

/// What a tab is doing right now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentState {
    Working,
    /// Idle at its prompt.
    #[default]
    Waiting,
    /// Stopped on a question or a permission request.
    Blocked,
    /// Finished or failed and nobody has looked yet.
    Attention,
    Exited,
}

impl AgentState {
    pub fn as_str(self) -> &'static str {
        match self {
            AgentState::Working => "working",
            AgentState::Waiting => "waiting",
            AgentState::Blocked => "blocked",
            AgentState::Attention => "attention",
            AgentState::Exited => "exited",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repo {
    pub name: String,
    pub path: PathBuf,
}

/// A worktree with its own branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    pub id: i64,
    pub repo: String,
    /// `<repo>/<directory name>`, unique.
    pub name: String,
    pub branch: String,
    pub path: PathBuf,
    pub base: Option<String>,
}

/// The setup command a repository asks for, pending the user's trust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setup {
    pub command: Vec<String>,
    /// Identifies the exact `atalaya.toml` that was shown.
    pub hash: String,
    pub trusted: bool,
}

/// Persisted definition of a tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tab {
    pub id: i64,
    pub space_id: i64,
    pub name: String,
    pub agent: Option<AgentKind>,
    pub command: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabInfo {
    #[serde(flatten)]
    pub tab: Tab,
    pub running: bool,
    pub exit_code: Option<u32>,
    pub state: AgentState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceInfo {
    #[serde(flatten)]
    pub space: Space,
    pub tabs: Vec<TabInfo>,
    /// What happened while creating it. Empty when listing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}
