//! Program lookup that never picks up an executable from a relative `PATH`
//! entry, so a file planted inside a worktree cannot shadow a real tool.

use std::path::{Path, PathBuf};

use crate::{Error, Result};

pub fn resolve(program: &str) -> Result<PathBuf> {
    resolve_in(
        program,
        std::env::var_os("PATH").unwrap_or_default().as_ref(),
    )
}

fn resolve_in(program: &str, path_var: &std::ffi::OsStr) -> Result<PathBuf> {
    let as_path = Path::new(program);
    if as_path.components().count() > 1 || as_path.is_absolute() {
        return if as_path.is_absolute() && is_executable(as_path) {
            Ok(as_path.to_path_buf())
        } else {
            Err(Error::invalid(format!(
                "program {program:?} must be an absolute path to an executable or a bare name"
            )))
        };
    }
    for dir in std::env::split_paths(path_var).filter(|d| d.is_absolute()) {
        for candidate in candidates(&dir, program) {
            if is_executable(&candidate) {
                return Ok(candidate);
            }
        }
    }
    Err(Error::NotFound(format!(
        "program {program:?} is not in PATH"
    )))
}

#[cfg(not(windows))]
fn candidates(dir: &Path, program: &str) -> Vec<PathBuf> {
    vec![dir.join(program)]
}

#[cfg(windows)]
fn candidates(dir: &Path, program: &str) -> Vec<PathBuf> {
    if Path::new(program).extension().is_some() {
        return vec![dir.join(program)];
    }
    ["exe", "cmd", "bat"]
        .iter()
        .map(|ext| dir.join(format!("{program}.{ext}")))
        .collect()
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn ignores_relative_path_entries() {
        let found = resolve_in("sh", "relative:.:/bin".as_ref()).unwrap();
        assert_eq!(found, PathBuf::from("/bin/sh"));
        assert!(resolve_in("sh", "relative:.".as_ref()).is_err());
        assert!(resolve_in("./sh", "/bin".as_ref()).is_err());
    }
}
