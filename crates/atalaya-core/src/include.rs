//! `.worktreeinclude`: untracked files (local configuration, `.env`) copied
//! from the main work tree into a new space.
//!
//! The list comes from the repository, so it is untrusted: entries stay inside
//! the repository, symlinks are never followed and nothing is overwritten.
//! File contents are never logged.

use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::config::read_limited;
use crate::{Error, Result};

pub const INCLUDE_FILE: &str = ".worktreeinclude";
const MAX_FILES: usize = 1000;
const MAX_BYTES: u64 = 100 * 1024 * 1024;

#[derive(Debug, Default, PartialEq)]
pub struct Copied {
    pub files: usize,
    /// Entries that were refused or could not be copied, with the reason.
    pub skipped: Vec<String>,
}

pub fn copy_included(repo: &Path, worktree: &Path) -> Result<Copied> {
    let mut copied = Copied::default();
    let Some(list) = read_limited(&repo.join(INCLUDE_FILE))? else {
        return Ok(copied);
    };
    let mut budget = MAX_BYTES;
    for line in list.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(parts) = segments(line) else {
            copied
                .skipped
                .push(format!("{line}: not a path inside the repository"));
            continue;
        };
        for relative in expand(repo, &parts) {
            copy(repo, worktree, &relative, &mut copied, &mut budget)?;
        }
    }
    Ok(copied)
}

/// Relative segments, or `None` for anything that could leave the repository.
fn segments(entry: &str) -> Option<Vec<&str>> {
    let path = Path::new(entry.trim_end_matches('/'));
    path.components()
        .map(|c| match c {
            Component::Normal(part) => part.to_str().filter(|p| !p.eq_ignore_ascii_case(".git")),
            _ => None,
        })
        .collect()
}

/// Expands `*` within single segments, without following symlinked parents.
fn expand(repo: &Path, parts: &[&str]) -> Vec<PathBuf> {
    let mut found = vec![PathBuf::new()];
    for part in parts {
        let mut next = Vec::new();
        for base in &found {
            let dir = repo.join(base);
            if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                continue;
            }
            if part.contains('*') {
                let Ok(entries) = fs::read_dir(&dir) else {
                    continue;
                };
                let mut names: Vec<String> = entries
                    .filter_map(|e| e.ok()?.file_name().into_string().ok())
                    .filter(|n| !n.eq_ignore_ascii_case(".git") && matches(part, n))
                    .collect();
                names.sort();
                next.extend(names.into_iter().map(|n| base.join(n)));
            } else if dir.join(part).symlink_metadata().is_ok() {
                next.push(base.join(part));
            }
        }
        found = next;
    }
    found
}

fn matches(pattern: &str, name: &str) -> bool {
    let mut pieces = pattern.split('*');
    let first = pieces.next().unwrap_or("");
    let Some(mut rest) = name.strip_prefix(first) else {
        return false;
    };
    let pieces: Vec<&str> = pieces.collect();
    let Some((last, middle)) = pieces.split_last() else {
        return rest.is_empty();
    };
    for piece in middle {
        match rest.find(piece) {
            Some(at) => rest = &rest[at + piece.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

fn copy(
    repo: &Path,
    worktree: &Path,
    relative: &Path,
    copied: &mut Copied,
    budget: &mut u64,
) -> Result<()> {
    let source = repo.join(relative);
    let meta = source.symlink_metadata()?;
    let shown = relative.display();
    if meta.is_symlink() {
        copied
            .skipped
            .push(format!("{shown}: symlinks are not copied"));
        return Ok(());
    }
    if meta.is_dir() {
        let mut names: Vec<_> = fs::read_dir(&source)?
            .collect::<std::io::Result<Vec<_>>>()?
            .into_iter()
            .map(|e| e.file_name())
            .filter(|n| !n.eq_ignore_ascii_case(".git"))
            .collect();
        names.sort();
        for name in names {
            copy(repo, worktree, &relative.join(name), copied, budget)?;
        }
        return Ok(());
    }
    if !meta.is_file() {
        return Ok(());
    }
    if copied.files >= MAX_FILES || meta.len() > *budget {
        return Err(Error::invalid(format!(
            "{INCLUDE_FILE} selects more than {MAX_FILES} files or 100 MB"
        )));
    }
    // A tracked symlink in the branch must not redirect the write outside.
    let mut target = worktree.to_path_buf();
    for component in relative.parent().into_iter().flat_map(Path::components) {
        target.push(component);
        match target.symlink_metadata() {
            Ok(m) if m.is_dir() => {}
            Ok(_) => {
                copied
                    .skipped
                    .push(format!("{shown}: destination is not a directory"));
                return Ok(());
            }
            Err(_) => fs::create_dir(&target)?,
        }
    }
    let target = worktree.join(relative);
    // Already there (tracked in the branch): leave it alone.
    if target.symlink_metadata().is_ok() {
        return Ok(());
    }
    let mut from = fs::File::open(&source)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut to = options.open(&target)?;
    std::io::copy(&mut from, &mut to)?;
    to.set_permissions(meta.permissions())?;
    copied.files += 1;
    *budget -= meta.len();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests::TempDir;

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn setup(list: &str) -> (TempDir, PathBuf, PathBuf) {
        let tmp = TempDir::new();
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("wt");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&wt).unwrap();
        fs::write(repo.join(INCLUDE_FILE), list).unwrap();
        (tmp, repo, wt)
    }

    #[test]
    fn copies_files_patterns_and_directories_without_overwriting() {
        let (_tmp, repo, wt) = setup("# local\n.env*\nconfig/local\nkept\nmissing\n");
        write(&repo, ".env", "a");
        write(&repo, ".env.local", "b");
        write(&repo, "config/local/x.toml", "c");
        write(&repo, "kept", "from repo");
        write(&wt, "kept", "from branch");
        let copied = copy_included(&repo, &wt).unwrap();
        assert_eq!(copied.files, 3);
        assert_eq!(
            fs::read_to_string(wt.join("config/local/x.toml")).unwrap(),
            "c"
        );
        assert_eq!(fs::read_to_string(wt.join("kept")).unwrap(), "from branch");
    }

    #[test]
    fn malicious_entries_are_refused() {
        let (tmp, repo, wt) = setup("../secret\n/etc/hosts\n.git/config\na/../../secret\n");
        write(tmp.path(), "secret", "s");
        write(&repo, ".git/config", "g");
        let copied = copy_included(&repo, &wt).unwrap();
        assert_eq!((copied.files, copied.skipped.len()), (0, 4));
        assert_eq!(fs::read_dir(&wt).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_never_lead_outside() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let (tmp, repo, wt) = setup("link\ndir/file\nsub/file\nrun.sh\n");
        let outside = tmp.path().join("outside");
        write(&outside, "file", "outside");
        symlink(outside.join("file"), repo.join("link")).unwrap();
        symlink(&outside, repo.join("dir")).unwrap();
        write(&repo, "sub/file", "inside");
        symlink(&outside, wt.join("sub")).unwrap();
        write(&repo, "run.sh", "x");
        fs::set_permissions(repo.join("run.sh"), fs::Permissions::from_mode(0o750)).unwrap();

        let copied = copy_included(&repo, &wt).unwrap();
        assert_eq!(copied.files, 1);
        assert_eq!(fs::read_to_string(outside.join("file")).unwrap(), "outside");
        let mode = fs::metadata(wt.join("run.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o750);
    }

    #[test]
    fn star_matching() {
        assert!(matches(".env*", ".env.local"));
        assert!(matches("*.local.*", "a.local.toml"));
        assert!(!matches("*.toml", "toml"));
        assert!(!matches("a*b", "acbd"));
    }
}
