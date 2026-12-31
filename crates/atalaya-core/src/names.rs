//! Strict validation of every user supplied name before it reaches the file
//! system or a command line.

use crate::{Error, Result};

const MAX_REPO_NAME: usize = 64;
const MAX_TAB_NAME: usize = 64;
const MAX_BRANCH: usize = 200;

/// Directory name for the worktree of `branch`. Slashes are flattened so a
/// branch never creates nested directories.
pub fn directory_name(branch: &str) -> String {
    let flat: String = branch
        .chars()
        .map(|c| match c {
            '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect();
    let stem = flat.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit()));
    if reserved || flat.is_empty() || flat.starts_with('.') {
        format!("_{flat}")
    } else {
        flat
    }
}

pub fn repo_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= MAX_REPO_NAME
        && !name.starts_with(['.', '-'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "invalid repository name {name:?}: use letters, digits, '.', '_' or '-'"
        )))
    }
}

pub fn tab_name(name: &str) -> Result<()> {
    let ok = !name.trim().is_empty()
        && name.chars().count() <= MAX_TAB_NAME
        && !name.chars().any(|c| c.is_control() || is_bidi_control(c));
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(
            "invalid tab name: 1 to 64 printable characters",
        ))
    }
}

/// Unicode characters that reorder text and can disguise a name.
pub fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Makes untrusted text safe to print: no escape sequences or reordering.
pub fn printable(text: &str) -> String {
    text.chars()
        .filter(|&c| c == '\n' || c == '\t' || (!c.is_control() && !is_bidi_control(c)))
        .collect()
}

/// Conservative subset of `git check-ref-format`. Git validates again.
pub fn branch(name: &str) -> Result<()> {
    let bad = name.is_empty()
        || name.len() > MAX_BRANCH
        || name == "HEAD"
        || name == "@"
        || name.starts_with(['-', '/'])
        || name.ends_with(['/', '.'])
        || name.contains("..")
        || name.contains("//")
        || name.contains("@{")
        || name.chars().any(|c| {
            c.is_control()
                || is_bidi_control(c)
                || matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        })
        || name
            .split('/')
            .any(|part| part.starts_with('.') || part.ends_with(".lock"));
    if bad {
        Err(Error::invalid(format!("invalid branch name {name:?}")))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_name_replace_barrers() {
        assert_eq!(directory_name("feature/login"), "feature-login")
    }

    #[test]
    fn directory_name_never_escapes_or_hits_reserved_names() {
        assert_eq!(directory_name(".."), "_..");
        assert_eq!(directory_name("a\\..\\b"), "a-..-b");
        assert_eq!(directory_name("con"), "_con");
        assert_eq!(directory_name("COM1.txt"), "_COM1.txt");
        assert_eq!(directory_name("community"), "community");
    }

    #[test]
    fn branch_rejects_malicious_input() {
        for bad in [
            "",
            "-x",
            "--upload-pack=sh",
            "../x",
            "a/../b",
            "a b",
            "a\nb",
            "x.lock",
            "a@{1}",
            "/abs",
            "a//b",
            ".hidden",
            "HEAD",
            "a\u{202E}b",
        ] {
            assert!(branch(bad).is_err(), "{bad:?} should be rejected");
        }
        for good in ["main", "feature/login", "fix-123", "user/año", "a.b_c"] {
            assert!(branch(good).is_ok(), "{good:?} should be accepted");
        }
    }

    #[test]
    fn repo_and_tab_names() {
        assert!(repo_name("atalaya.rs").is_ok());
        for bad in ["", ".git", "-a", "a/b", "a b", ".."] {
            assert!(repo_name(bad).is_err(), "{bad:?}");
        }
        assert!(tab_name("Claude review").is_ok());
        assert!(tab_name("  ").is_err());
        assert!(tab_name("a\x1b[31m").is_err());
    }
}
