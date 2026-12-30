//! Git through the CLI, always with an argument vector (never a shell), with
//! hooks and fsmonitor disabled so that managing worktrees does not execute
//! code that came with the repository.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::{Error, Result, exec, names};

#[cfg(windows)]
const NULL_DEVICE: &str = "NUL";
#[cfg(not(windows))]
const NULL_DEVICE: &str = "/dev/null";

#[derive(Debug, Clone)]
pub struct Git {
    program: PathBuf,
}

impl Git {
    pub fn discover() -> Result<Self> {
        Ok(Git {
            program: exec::resolve("git")?,
        })
    }

    /// A git command that ignores repository provided hooks and the caller's
    /// `GIT_*` redirections.
    pub fn command(&self, dir: &Path) -> Command {
        let mut command = Command::new(&self.program);
        command
            .arg("-C")
            .arg(dir)
            .args(["-c", &format!("core.hooksPath={NULL_DEVICE}")])
            .args(["-c", "core.fsmonitor=false"])
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("LC_ALL", "C")
            .stdin(Stdio::null());
        for var in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_NAMESPACE",
        ] {
            command.env_remove(var);
        }
        command
    }

    pub fn run<I, S>(&self, dir: &Path, args: I) -> Result<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let output = self.command(dir).args(args).output()?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(Error::Git(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ))
        }
    }

    fn succeeds(&self, dir: &Path, args: &[&str]) -> Result<bool> {
        Ok(self
            .command(dir)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?
            .success())
    }

    /// Root of the main (non bare) work tree containing `path`.
    pub fn repo_root(&self, path: &Path) -> Result<PathBuf> {
        let out = self.run(path, ["rev-parse", "--show-toplevel"])?;
        Ok(PathBuf::from(out.trim_end_matches(['\n', '\r'])).canonicalize()?)
    }

    pub fn branch_exists(&self, repo: &Path, branch: &str) -> Result<bool> {
        names::branch(branch)?;
        self.succeeds(
            repo,
            &[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ],
        )
    }

    /// Creates a worktree at `path`. A new branch starts from `base` (default
    /// `HEAD`) and never tracks a remote branch.
    pub fn add_worktree(
        &self,
        repo: &Path,
        path: &Path,
        branch: &str,
        base: Option<&str>,
    ) -> Result<()> {
        names::branch(branch)?;
        self.run(repo, ["check-ref-format", "--branch", branch])?;
        let mut command = self.command(repo);
        command.args(["worktree", "add"]);
        if self.branch_exists(repo, branch)? {
            if base.is_some() {
                return Err(Error::Conflict(format!(
                    "branch {branch:?} already exists, so a base cannot be applied"
                )));
            }
            command.arg("--").arg(path).arg(branch);
        } else {
            let base = base.unwrap_or("HEAD");
            self.verify_commit(repo, base)?;
            command
                .args(["--no-track", "-b", branch, "--"])
                .arg(path)
                .arg(base);
        }
        let output = command.output()?;
        if output.status.success() {
            Ok(())
        } else {
            Err(Error::Git(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ))
        }
    }

    pub fn verify_commit(&self, repo: &Path, rev: &str) -> Result<()> {
        if rev.starts_with('-') || rev.chars().any(char::is_control) {
            return Err(Error::invalid(format!("invalid revision {rev:?}")));
        }
        let spec = format!("{rev}^{{commit}}");
        if self.succeeds(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &spec,
            ],
        )? {
            Ok(())
        } else {
            Err(Error::NotFound(format!("no commit {rev:?}")))
        }
    }

    /// Refuses a worktree whose `.git` file no longer points into `repo`: its
    /// configuration could then name programs for git to run.
    pub fn verify_worktree(&self, repo: &Path, worktree: &Path) -> Result<()> {
        let refused = || {
            Error::Conflict(format!(
                "{} is no longer linked to its repository",
                worktree.display()
            ))
        };
        let pointer = worktree.join(".git");
        let text = crate::config::read_limited(&pointer)?.ok_or_else(refused)?;
        let target = text.strip_prefix("gitdir:").ok_or_else(refused)?.trim();
        let target = worktree.join(target).canonicalize()?;
        let common = self.run(
            repo,
            ["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        let worktrees = Path::new(common.trim()).join("worktrees").canonicalize()?;
        if target.starts_with(worktrees) {
            Ok(())
        } else {
            Err(refused())
        }
    }

    /// Ignored files and directories, which removing a worktree deletes.
    pub fn ignored(&self, worktree: &Path) -> Result<Vec<String>> {
        let out = self.run(
            worktree,
            [
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "--directory",
                "-z",
            ],
        )?;
        Ok(out
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect())
    }

    /// True with a checked out submodule, which git refuses to remove.
    pub fn has_submodules(&self, worktree: &Path) -> Result<bool> {
        let out = self.run(worktree, ["ls-files", "--stage", "-z"])?;
        Ok(out.split('\0').any(|entry| {
            entry.starts_with("160000 ")
                && entry
                    .split_once('\t')
                    .is_some_and(|(_, path)| worktree.join(path).join(".git").exists())
        }))
    }

    /// True with staged, unstaged or untracked changes.
    pub fn is_dirty(&self, worktree: &Path) -> Result<bool> {
        let out = self.run(
            worktree,
            [
                "status",
                "--porcelain",
                "--untracked-files=all",
                // Looking inside a submodule would run its configuration.
                "--ignore-submodules=dirty",
            ],
        )?;
        Ok(!out.trim().is_empty())
    }

    /// Never forces: git itself also refuses to drop modified files.
    pub fn remove_worktree(&self, repo: &Path, path: &Path) -> Result<()> {
        self.verify_worktree(repo, path)?;
        if self.is_dirty(path)? {
            return Err(Error::Conflict(format!(
                "{} has uncommitted changes; commit or discard them first",
                path.display()
            )));
        }
        let mut command = self.command(repo);
        command.args(["worktree", "remove", "--"]).arg(path);
        let output = command.output()?;
        if output.status.success() {
            Ok(())
        } else {
            Err(Error::Git(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ))
        }
    }

    pub fn worktrees(&self, repo: &Path) -> Result<Vec<PathBuf>> {
        let out = self.run(repo, ["worktree", "list", "--porcelain"])?;
        Ok(out
            .lines()
            .filter_map(|l| l.strip_prefix("worktree "))
            .map(PathBuf::from)
            .collect())
    }

    pub fn prune_worktrees(&self, repo: &Path) -> Result<()> {
        self.run(repo, ["worktree", "prune"]).map(drop)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::state::tests::TempDir;

    pub(crate) fn sample_repo(tmp: &TempDir) -> (Git, PathBuf) {
        let git = Git::discover().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git.run(&repo, ["init", "-q", "-b", "main"]).unwrap();
        for (key, value) in [
            ("user.name", "Test"),
            ("user.email", "test@example.invalid"),
            ("commit.gpgsign", "false"),
        ] {
            git.run(&repo, ["config", key, value]).unwrap();
        }
        std::fs::write(repo.join("file"), "1").unwrap();
        git.run(&repo, ["add", "."]).unwrap();
        git.run(&repo, ["commit", "-qm", "init"]).unwrap();
        (git, repo)
    }

    #[test]
    fn creates_lists_and_removes_worktrees() {
        let tmp = TempDir::new();
        let (git, repo) = sample_repo(&tmp);
        let path = tmp.path().join("wt");
        git.add_worktree(&repo, &path, "feature/x", None).unwrap();
        assert_eq!(git.worktrees(&repo).unwrap().len(), 2);
        std::fs::write(path.join("new"), "x").unwrap();
        assert_eq!(
            git.remove_worktree(&repo, &path).unwrap_err().code(),
            "conflict"
        );
        assert!(path.join("new").exists());
        std::fs::remove_file(path.join("new")).unwrap();
        git.remove_worktree(&repo, &path).unwrap();
        assert!(!path.exists());
        assert!(git.branch_exists(&repo, "feature/x").unwrap());
    }

    #[test]
    fn new_branch_does_not_track_a_differently_named_remote() {
        let tmp = TempDir::new();
        let (git, repo) = sample_repo(&tmp);
        git.run(&repo, ["config", "branch.autoSetupMerge", "always"])
            .unwrap();
        let path = tmp.path().join("wt");
        git.add_worktree(&repo, &path, "topic", Some("main"))
            .unwrap();
        assert!(
            git.run(&repo, ["config", "branch.topic.merge"]).is_err(),
            "no upstream"
        );
    }

    #[test]
    fn rejects_malicious_branch_and_base() {
        let tmp = TempDir::new();
        let (git, repo) = sample_repo(&tmp);
        let path = tmp.path().join("wt");
        for branch in ["--force", "a;rm -rf /", "../../x", "x\ny"] {
            assert!(git.add_worktree(&repo, &path, branch, None).is_err());
        }
        for base in ["--output=/tmp/x", "nope", "-f"] {
            assert!(git.add_worktree(&repo, &path, "ok", Some(base)).is_err());
        }
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn repository_hooks_do_not_run() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new();
        let (git, repo) = sample_repo(&tmp);
        let marker = tmp.path().join("ran");
        let hook = repo.join(".git/hooks/post-checkout");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        git.add_worktree(&repo, &tmp.path().join("wt"), "hooked", None)
            .unwrap();
        assert!(!marker.exists());
    }

    #[test]
    fn a_replaced_git_pointer_is_refused_and_ignored_files_are_listed() {
        let tmp = TempDir::new();
        let (git, repo) = sample_repo(&tmp);
        let wt = tmp.path().join("wt");
        git.add_worktree(&repo, &wt, "topic", None).unwrap();
        git.verify_worktree(&repo, &wt).unwrap();
        std::fs::write(repo.join(".git/info/exclude"), "local\n").unwrap();
        std::fs::write(wt.join("local"), "x").unwrap();
        assert_eq!(git.ignored(&wt).unwrap(), ["local"]);

        let fake = tmp.path().join("fake");
        std::fs::create_dir(&fake).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", fake.display())).unwrap();
        assert_eq!(
            git.verify_worktree(&repo, &wt).unwrap_err().code(),
            "conflict"
        );
        assert!(git.remove_worktree(&repo, &wt).is_err());
        assert!(wt.join("local").exists());
    }

    #[test]
    fn a_checked_out_submodule_is_detected() {
        let tmp = TempDir::new();
        let (git, repo) = sample_repo(&tmp);
        assert!(!git.has_submodules(&repo).unwrap());
        let inner = repo.join("inner");
        std::fs::create_dir(&inner).unwrap();
        git.run(&inner, ["init", "-q"]).unwrap();
        git.run(
            &inner,
            [
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "i",
                "--allow-empty",
            ],
        )
        .unwrap();
        git.run(&repo, ["add", "inner"]).unwrap();
        assert!(git.has_submodules(&repo).unwrap());
    }
}
