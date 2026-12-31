//! What Atalaya knows about each supported agent. Commands are the bare
//! programs, so every agent keeps its own permission prompts.

use crate::model::AgentKind;

pub struct Adapter {
    pub program: &'static str,
    pub label: &'static str,
    /// Lower case fragments that mean the agent is asking for something.
    pub blocked: &'static [&'static str],
    /// Lower case fragments shown only while it is busy.
    pub working: &'static [&'static str],
}

const CONFIRM: &[&str] = &["(y/n)", "[y/n]", "press enter to confirm"];
const INTERRUPT: &[&str] = &["esc to interrupt"];

pub fn adapter(agent: AgentKind) -> Adapter {
    match agent {
        AgentKind::Claude => Adapter {
            program: "claude",
            label: "Claude Code",
            blocked: &["do you want to", "would you like to proceed"],
            working: INTERRUPT,
        },
        AgentKind::Codex => Adapter {
            program: "codex",
            label: "GPT / Codex",
            blocked: &["allow command", "would you like to run", "approve this"],
            working: INTERRUPT,
        },
        AgentKind::Gemini => Adapter {
            program: "gemini",
            label: "Gemini",
            blocked: &[
                "apply this change",
                "allow execution",
                "waiting for user confirmation",
            ],
            working: &["esc to cancel"],
        },
        AgentKind::Antigravity => Adapter {
            program: "agy",
            label: "Antigravity",
            blocked: &["do you want to", "allow execution"],
            working: &["esc to interrupt", "esc to cancel"],
        },
    }
}

impl Adapter {
    pub fn blocked_patterns(&self) -> impl Iterator<Item = &'static str> {
        self.blocked.iter().chain(CONFIRM).copied()
    }
}
