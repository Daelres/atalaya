//! Pull request status through the user's own `gh` session. Atalaya never
//! reads or stores a token.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::{Error, Result, exec, names};

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_OUTPUT: u64 = 2 * 1024 * 1024;
const FIELDS: &str = "number,title,url,state,baseRefName,headRefOid,statusCheckRollup";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checks {
    pub passed: usize,
    pub failed: usize,
    pub pending: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub url: String,
    /// `OPEN`, `CLOSED` or `MERGED`.
    pub state: String,
    pub base: String,
    pub head_oid: String,
    pub checks: Checks,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Raw {
    number: u64,
    title: String,
    url: String,
    state: String,
    base_ref_name: String,
    head_ref_oid: String,
    #[serde(default)]
    status_check_rollup: Option<Vec<RawCheck>>,
}

/// Check runs have `status`/`conclusion`; commit statuses have `state`.
#[derive(Deserialize)]
struct RawCheck {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    state: Option<String>,
}

fn parse(json: &str) -> Result<PullRequest> {
    let raw: Raw = serde_json::from_str(json)?;
    let mut checks = Checks::default();
    for check in raw.status_check_rollup.unwrap_or_default() {
        let done = check.status.as_deref().is_none_or(|s| s == "COMPLETED");
        let result = check.conclusion.or(check.state).unwrap_or_default();
        match result.as_str() {
            "SUCCESS" | "NEUTRAL" | "SKIPPED" if done => checks.passed += 1,
            "PENDING" | "EXPECTED" | "" => checks.pending += 1,
            _ if done => checks.failed += 1,
            _ => checks.pending += 1,
        }
    }
    Ok(PullRequest {
        number: raw.number,
        title: raw.title,
        url: raw.url,
        state: raw.state,
        base: raw.base_ref_name,
        head_oid: raw.head_ref_oid,
        checks,
    })
}

#[derive(Debug, Clone)]
pub struct GitHub {
    program: PathBuf,
}

impl GitHub {
    pub fn new(program: Option<&str>) -> Result<Self> {
        Ok(GitHub {
            program: exec::resolve(program.unwrap_or("gh"))?,
        })
    }

    /// The pull request of `branch`, if there is one.
    pub fn pull_request(&self, dir: &Path, branch: &str) -> Result<Option<PullRequest>> {
        names::branch(branch)?;
        match self.run(dir, &["pr", "view", "--json", FIELDS, "--", branch]) {
            Ok(out) => parse(&out).map(Some),
            Err(Error::Git(message)) if message.contains("no pull requests found") => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn open_pull_requests(&self, dir: &Path, branch: &str) -> Result<usize> {
        names::branch(branch)?;
        let out = self.run(
            dir,
            &[
                "pr", "list", "--head", branch, "--state", "open", "--json", "number",
            ],
        )?;
        Ok(serde_json::from_str::<Vec<serde_json::Value>>(&out)?.len())
    }

    pub fn default_branch(&self, dir: &Path) -> Result<String> {
        let out = self.run(dir, &["repo", "view", "--json", "defaultBranchRef"])?;
        let value: serde_json::Value = serde_json::from_str(&out)?;
        value["defaultBranchRef"]["name"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| Error::NotFound("the repository has no default branch".into()))
    }

    fn run(&self, dir: &Path, args: &[&str]) -> Result<String> {
        let mut child = Command::new(&self.program)
            .args(args)
            .current_dir(dir)
            .env("GH_PROMPT_DISABLED", "1")
            .env("NO_COLOR", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        // Drain both pipes while waiting so a long answer cannot stall gh.
        let drain = |pipe: Option<Box<dyn Read + Send>>| {
            thread::spawn(move || {
                let mut text = String::new();
                if let Some(pipe) = pipe {
                    let _ = pipe.take(MAX_OUTPUT).read_to_string(&mut text);
                }
                text
            })
        };
        let out = drain(child.stdout.take().map(|p| Box::new(p) as _));
        let err = drain(child.stderr.take().map(|p| Box::new(p) as _));
        let deadline = Instant::now() + TIMEOUT;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Git("gh did not answer in 30 seconds".into()));
            }
            thread::sleep(Duration::from_millis(20));
        };
        let out = out.join().unwrap_or_default();
        if status.success() {
            Ok(out)
        } else {
            Err(Error::Git(
                err.join().unwrap_or_default().trim().to_string(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_simulated_answer() {
        let pr = parse(
            r#"{"number":7,"title":"t","url":"u","state":"OPEN","baseRefName":"main","headRefOid":"abc",
            "statusCheckRollup":[
              {"status":"COMPLETED","conclusion":"SUCCESS"},
              {"status":"COMPLETED","conclusion":"SKIPPED"},
              {"status":"COMPLETED","conclusion":"FAILURE"},
              {"status":"IN_PROGRESS","conclusion":""},
              {"state":"SUCCESS"},{"state":"PENDING"}]}"#,
        )
        .unwrap();
        assert_eq!(
            pr.checks,
            Checks {
                passed: 3,
                failed: 1,
                pending: 2
            }
        );
        assert_eq!((pr.number, pr.base.as_str()), (7, "main"));
    }
}
