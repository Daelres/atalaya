//! When a merged space may be removed. Anything unknown means keep.

use serde::{Deserialize, Serialize};

use crate::github::PullRequest;

#[derive(Debug, Clone)]
pub struct Facts {
    pub pull_request: Option<PullRequest>,
    pub default_branch: String,
    /// Commit checked out in the space.
    pub head: String,
    pub dirty: bool,
    /// Ignored files that removal would delete for good.
    pub ignored_files: bool,
    pub open_pull_requests: usize,
    /// An agent is running, or a tab has processes beyond its shell.
    pub busy: bool,
    pub recently_active: bool,
}

/// `None` when the space can go.
pub fn keep_reason(facts: &Facts) -> Option<&'static str> {
    let Some(pr) = &facts.pull_request else {
        return Some("no pull request");
    };
    if pr.state != "MERGED" {
        Some("pull request is not merged")
    } else if pr.base != facts.default_branch {
        Some("merged into a branch other than the default one")
    } else if facts.dirty {
        Some("uncommitted changes")
    } else if facts.ignored_files {
        Some("ignored files would be deleted (see cleanup.delete_ignored)")
    } else if facts.head != pr.head_oid {
        Some("local commits differ from the merged pull request")
    } else if facts.open_pull_requests > 0 {
        Some("another pull request is open")
    } else if facts.busy {
        Some("a process is running in it")
    } else if facts.recently_active {
        Some("recent activity")
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanItem {
    pub space: String,
    /// `removed`, `would_remove` or `kept`.
    pub action: String,
    pub reason: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::Checks;

    fn removable() -> Facts {
        Facts {
            pull_request: Some(PullRequest {
                number: 1,
                title: String::new(),
                url: String::new(),
                state: "MERGED".into(),
                base: "main".into(),
                head_oid: "a".into(),
                checks: Checks::default(),
            }),
            default_branch: "main".into(),
            head: "a".into(),
            dirty: false,
            ignored_files: false,
            open_pull_requests: 0,
            busy: false,
            recently_active: false,
        }
    }

    #[test]
    fn every_doubt_keeps_the_space() {
        assert_eq!(keep_reason(&removable()), None);
        let cases: [fn(&mut Facts); 9] = [
            |f| f.pull_request = None,
            |f| f.pull_request.as_mut().unwrap().state = "CLOSED".into(),
            |f| f.pull_request.as_mut().unwrap().base = "develop".into(),
            |f| f.dirty = true,
            |f| f.ignored_files = true,
            |f| f.head = "b".into(),
            |f| f.open_pull_requests = 1,
            |f| f.busy = true,
            |f| f.recently_active = true,
        ];
        for change in cases {
            let mut facts = removable();
            change(&mut facts);
            assert!(keep_reason(&facts).is_some(), "{facts:?}");
        }
    }
}
