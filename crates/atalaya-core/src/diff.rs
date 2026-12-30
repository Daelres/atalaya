//! The changes of a space, parsed from git, and review comments sent back to
//! its agent. Diff content is untrusted data from start to end.

use std::io::Read;
use std::path::Path;
use std::process::Stdio;

use serde::{Deserialize, Serialize};

use crate::git::Git;
use crate::names::is_bidi_control;
use crate::{Error, Result};

const MAX_DIFF_BYTES: u64 = 2 * 1024 * 1024;
const MAX_UNTRACKED_BYTES: u64 = 256 * 1024;
const MAX_COMMENT: usize = 4000;
const MAX_FILES: usize = 500;
const MAX_LINES: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Context,
    Added,
    Removed,
    Hunk,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    pub kind: Kind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    pub path: String,
    pub binary: bool,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diff {
    pub files: Vec<File>,
    pub truncated: bool,
}

/// Everything since the space left `base`: commits, edits and new files.
pub fn of_worktree(git: &Git, worktree: &Path, base: &str) -> Result<Diff> {
    git.verify_commit(worktree, base)?;
    let fork = git.run(worktree, ["merge-base", base, "HEAD"])?;
    let mut child = git
        .command(worktree)
        .args(["-c", "core.quotepath=false", "diff", "--no-color"])
        // Repository attributes must not be able to run programs.
        .args([
            "--no-ext-diff",
            "--no-textconv",
            "--find-renames",
            "--ignore-submodules=dirty",
        ])
        .args(["--src-prefix=a/", "--dst-prefix=b/", fork.trim(), "--"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut bytes = Vec::new();
    if let Some(out) = child.stdout.take() {
        out.take(MAX_DIFF_BYTES + 1).read_to_end(&mut bytes)?;
    }
    let truncated = bytes.len() as u64 > MAX_DIFF_BYTES;
    if truncated {
        let _ = child.kill();
    }
    let status = child.wait()?;
    if !truncated && !status.success() {
        return Err(Error::Git("git diff failed".into()));
    }
    let mut diff = parse(&String::from_utf8_lossy(&bytes));
    diff.truncated = truncated;
    add_untracked(git, worktree, &mut diff)?;
    bound(&mut diff);
    Ok(diff)
}

/// Keeps the answer well under the size of one API message.
fn bound(diff: &mut Diff) {
    diff.truncated |= diff.files.len() > MAX_FILES;
    diff.files.truncate(MAX_FILES);
    let mut left = MAX_LINES;
    for file in &mut diff.files {
        diff.truncated |= file.lines.len() > left;
        file.lines.truncate(left);
        left -= file.lines.len();
    }
}

fn add_untracked(git: &Git, worktree: &Path, diff: &mut Diff) -> Result<()> {
    let list = git.run(
        worktree,
        ["ls-files", "--others", "--exclude-standard", "-z"],
    )?;
    let mut budget = MAX_DIFF_BYTES;
    for path in list.split('\0').filter(|p| !p.is_empty()) {
        if diff.files.len() > MAX_FILES {
            break;
        }
        let full = worktree.join(path);
        let Ok(meta) = full.symlink_metadata() else {
            continue;
        };
        let readable = meta.is_file() && meta.len() <= MAX_UNTRACKED_BYTES && meta.len() <= budget;
        let content = readable
            .then(|| std::fs::read(&full).ok())
            .flatten()
            .filter(|c| !c.contains(&0));
        if !readable {
            diff.truncated |= meta.is_file();
        }
        budget = budget.saturating_sub(meta.len());
        let lines = content.as_deref().map(|c| {
            String::from_utf8_lossy(c)
                .lines()
                .zip(1..)
                .map(|(text, n)| Line {
                    kind: Kind::Added,
                    old: None,
                    new: Some(n),
                    text: text.to_string(),
                })
                .collect::<Vec<_>>()
        });
        diff.files.push(File {
            path: path.to_string(),
            binary: lines.is_none(),
            lines: lines.unwrap_or_default(),
        });
    }
    Ok(())
}

pub fn parse(text: &str) -> Diff {
    let mut diff = Diff::default();
    let (mut old, mut new) = (0u32, 0u32);
    let mut in_hunk = false;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let path = rest.rsplit_once(" b/").map_or(rest, |(_, b)| b);
            diff.files.push(File {
                path: path.trim_matches('"').to_string(),
                binary: false,
                lines: Vec::new(),
            });
            in_hunk = false;
            continue;
        }
        let Some(file) = diff.files.last_mut() else {
            continue;
        };
        if let Some(header) = line.strip_prefix("@@ -") {
            let mut ranges = header.split(' ');
            let start = |r: Option<&str>| {
                r.and_then(|r| r.trim_start_matches('+').split(',').next()?.parse().ok())
                    .unwrap_or(0)
            };
            old = start(ranges.next());
            new = start(ranges.next());
            in_hunk = true;
            file.lines.push(Line {
                kind: Kind::Hunk,
                old: None,
                new: None,
                text: line.to_string(),
            });
        } else if !in_hunk {
            file.binary |= line.starts_with("Binary files ");
        } else {
            let (kind, text) = match line.split_at_checked(1) {
                Some(("+", text)) => (Kind::Added, text),
                Some(("-", text)) => (Kind::Removed, text),
                Some((" ", text)) => (Kind::Context, text),
                _ => continue,
            };
            let entry = Line {
                old: (kind != Kind::Added).then_some(old),
                new: (kind != Kind::Removed).then_some(new),
                kind,
                text: text.to_string(),
            };
            old += u32::from(entry.old.is_some());
            new += u32::from(entry.new.is_some());
            file.lines.push(entry);
        }
    }
    diff
}

/// The message typed into an agent. Control characters are removed so that a
/// file name or a comment cannot press keys in its terminal.
pub fn review_comment(file: &str, line: u32, comment: &str) -> Result<String> {
    let clean = |text: &str| -> String {
        text.chars()
            .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
            .filter(|&c| !c.is_control() && !is_bidi_control(c))
            .collect()
    };
    let comment = clean(comment).trim().to_string();
    if comment.is_empty() || comment.chars().count() > MAX_COMMENT {
        return Err(Error::invalid("a comment needs 1 to 4000 characters"));
    }
    Ok(format!(
        "Review comment on {} line {line}: {comment}",
        clean(file)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::sample_repo;
    use crate::state::tests::TempDir;

    #[test]
    fn shows_commits_edits_and_new_files_without_running_drivers() {
        let tmp = TempDir::new();
        let (git, repo) = sample_repo(&tmp);
        let wt = tmp.path().join("wt");
        git.add_worktree(&repo, &wt, "topic", None).unwrap();
        let marker = tmp.path().join("ran");
        git.run(
            &repo,
            [
                "config",
                "diff.external",
                &format!("touch {}", marker.display()),
            ],
        )
        .unwrap();
        std::fs::write(wt.join("file"), "1\n<img src=x onerror=alert(1)>\n").unwrap();
        std::fs::write(wt.join("new"), "hello\n").unwrap();
        let diff = of_worktree(&git, &wt, "main").unwrap();
        assert_eq!(
            diff.files
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            ["file", "new"]
        );
        assert!(
            diff.files[0]
                .lines
                .iter()
                .any(|l| l.text.starts_with("<img"))
        );
        assert_eq!(diff.files[1].lines[0].new, Some(1));
        assert!(!marker.exists());
    }

    #[test]
    fn large_diffs_are_cut() {
        let text = format!(
            "diff --git a/x b/x\n@@ -0,0 +1,30000 @@\n{}",
            "+a\n".repeat(30_000)
        );
        let mut diff = parse(&text);
        bound(&mut diff);
        assert!(diff.truncated);
        assert_eq!(diff.files[0].lines.len(), MAX_LINES);
    }

    #[test]
    fn numbers_lines() {
        let diff = parse(
            "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -3,3 +3,3 @@ fn\n same\n--- old\n+++ new\n",
        );
        let numbers: Vec<_> = diff.files[0].lines[1..]
            .iter()
            .map(|l| (l.old, l.new, l.text.as_str()))
            .collect();
        assert_eq!(
            numbers,
            [
                (Some(3), Some(3), "same"),
                (Some(4), None, "-- old"),
                (None, Some(4), "++ new")
            ]
        );
    }

    #[test]
    fn comments_cannot_press_keys() {
        let text = review_comment("a\x1b[201~\r.rs", 3, "fix\r\nthis\x03 \u{202E}now").unwrap();
        assert_eq!(text, "Review comment on a[201~.rs line 3: fix this now");
        assert!(review_comment("a", 1, " \x1b ").is_err());
    }
}
