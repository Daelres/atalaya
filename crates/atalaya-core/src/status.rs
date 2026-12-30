//! Agent state from two sources: hooks reported through the API, which are
//! authoritative, and a heuristic over the screen. Terminal output is untrusted
//! data: it can only select one of the states below.

use std::time::Duration;

use crate::agents::adapter;
use crate::model::{AgentKind, AgentState};

/// Only the bottom of the screen describes what is happening now.
const TAIL_LINES: usize = 12;
/// Output this recent counts as activity.
pub const ACTIVITY_WINDOW: Duration = Duration::from_millis(1500);
const SPINNER: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

pub fn detect(agent: Option<AgentKind>, screen: &str, since_output: Duration) -> AgentState {
    let active = since_output < ACTIVITY_WINDOW;
    let Some(agent) = agent else {
        return if active {
            AgentState::Working
        } else {
            AgentState::Waiting
        };
    };
    let adapter = adapter(agent);
    let tail: Vec<&str> = screen
        .lines()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .take(TAIL_LINES)
        .collect();
    let lower = tail.join("\n").to_lowercase();
    if adapter.blocked_patterns().any(|p| lower.contains(p)) {
        AgentState::Blocked
    } else if active || adapter.working.iter().any(|p| lower.contains(p)) || lower.contains(SPINNER)
    {
        AgentState::Working
    } else {
        AgentState::Waiting
    }
}

/// Combines detections, hooks and whether somebody is looking.
#[derive(Debug, Default)]
pub struct Tracker {
    agent: bool,
    state: AgentState,
    hook: Option<AgentState>,
}

impl Tracker {
    pub fn new(agent: bool) -> Self {
        Tracker {
            agent,
            ..Default::default()
        }
    }

    pub fn state(&self) -> AgentState {
        self.state
    }

    pub fn hook(&mut self, state: AgentState) {
        self.hook = Some(state);
    }

    /// The user typed: whatever a hook said is stale and has been seen.
    pub fn input(&mut self) {
        self.hook = None;
        self.seen();
    }

    pub fn seen(&mut self) {
        if self.state == AgentState::Attention {
            self.state = AgentState::Waiting;
        }
        if self.hook == Some(AgentState::Attention) {
            self.hook = Some(AgentState::Waiting);
        }
    }

    /// Returns the new state when it changed.
    pub fn update(
        &mut self,
        detected: AgentState,
        exit: Option<Option<u32>>,
        watched: bool,
    ) -> Option<AgentState> {
        let previous = self.state;
        let next = match exit {
            Some(code) => {
                let failed = self.agent && code != Some(0) && !watched;
                // Once seen, a failure stays acknowledged.
                if failed && previous != AgentState::Exited && previous != AgentState::Waiting
                    || previous == AgentState::Attention && !watched
                {
                    AgentState::Attention
                } else {
                    AgentState::Exited
                }
            }
            None => {
                let mut next = match self.hook {
                    // A permission prompt wins over an older "working" hook.
                    Some(AgentState::Working) if detected == AgentState::Blocked => detected,
                    Some(hook) => hook,
                    None => detected,
                };
                let finished = self.agent
                    && next == AgentState::Waiting
                    && matches!(previous, AgentState::Working | AgentState::Attention);
                if finished {
                    next = AgentState::Attention;
                }
                if watched && next == AgentState::Attention {
                    next = AgentState::Waiting;
                }
                next
            }
        };
        self.state = next;
        (next != previous).then_some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AgentState::*;

    const IDLE: Duration = Duration::from_secs(10);

    #[test]
    fn recorded_screens() {
        let cases = [
            (
                AgentKind::Claude,
                "Edit file\n Do you want to make this edit?\n ❯ 1. Yes\n Esc to cancel",
                Blocked,
            ),
            (
                AgentKind::Claude,
                "✻ Cooking… (12s · esc to interrupt)\n> ",
                Working,
            ),
            (AgentKind::Claude, "Done.\n\n> \n  ? for shortcuts", Waiting),
            (
                AgentKind::Codex,
                "Would you like to run the following command?\n  rm x",
                Blocked,
            ),
            (
                AgentKind::Codex,
                "• Working (3s • esc to interrupt)",
                Working,
            ),
            (
                AgentKind::Gemini,
                "⠼ Reading files (esc to cancel, 4s)",
                Working,
            ),
            (
                AgentKind::Gemini,
                "Apply this change?\n ● Yes, allow once",
                Blocked,
            ),
            (AgentKind::Antigravity, "Run tests? [y/N]", Blocked),
        ];
        for (agent, screen, expected) in cases {
            assert_eq!(detect(Some(agent), screen, IDLE), expected, "{screen}");
        }
    }

    #[test]
    fn old_prompts_scrolled_away_are_ignored_and_shells_are_never_blocked() {
        let screen = format!("Do you want to proceed?\n{}", "line\n".repeat(20));
        assert_eq!(detect(Some(AgentKind::Claude), &screen, IDLE), Waiting);
        assert_eq!(detect(None, "continue? (y/n)", IDLE), Waiting);
        assert_eq!(detect(None, "", Duration::ZERO), Working);
    }

    #[test]
    fn finishing_unwatched_asks_for_attention_until_seen() {
        let mut t = Tracker::new(true);
        t.update(Working, None, false);
        assert_eq!(t.update(Waiting, None, false), Some(Attention));
        assert_eq!(t.update(Waiting, None, false), None);
        t.seen();
        assert_eq!(t.state(), Waiting);
        assert_eq!(t.update(Waiting, None, false), None);

        let mut watched = Tracker::new(true);
        watched.update(Working, None, true);
        assert_eq!(watched.update(Waiting, None, true), Some(Waiting));
    }

    #[test]
    fn hooks_win_until_the_user_types() {
        let mut t = Tracker::new(true);
        t.hook(Blocked);
        t.update(Working, None, false);
        assert_eq!(t.state(), Blocked);
        t.input();
        t.update(Working, None, false);
        assert_eq!(t.state(), Working);
        t.hook(Working);
        t.update(Blocked, None, false);
        assert_eq!(t.state(), Blocked);
    }

    #[test]
    fn failed_agents_ask_for_attention_once() {
        let mut t = Tracker::new(true);
        t.update(Working, None, false);
        assert_eq!(t.update(Waiting, Some(Some(1)), false), Some(Attention));
        assert_eq!(t.update(Waiting, Some(Some(1)), false), None);
        assert_eq!(t.update(Waiting, Some(Some(1)), true), Some(Exited));
        assert_eq!(t.update(Waiting, Some(Some(1)), false), None);

        let mut ok = Tracker::new(true);
        assert_eq!(ok.update(Waiting, Some(Some(0)), false), Some(Exited));
    }
}
