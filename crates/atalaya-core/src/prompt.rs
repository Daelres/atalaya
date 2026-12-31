//! Prompts typed into agents: templates per kind of work and the cleaning that
//! keeps them from pressing keys in a terminal.

use std::collections::BTreeMap;

use crate::names::is_bidi_control;
use crate::{Error, Result};

const MAX_PROMPT: usize = 16_000;
const TASK: &str = "{task}";

const BUILT_IN: [(&str, &str); 4] = [
    (
        "bugfix",
        "Fix this bug: {task}\nReproduce it with a failing test first, fix the cause, and run the tests.",
    ),
    (
        "feature",
        "Implement: {task}\nFollow the conventions of this repository and add tests.",
    ),
    (
        "refactor",
        "Refactor: {task}\nDo not change behavior. Run the tests before and after.",
    ),
    (
        "review",
        "Review the changes of this branch, focusing on: {task}\nReport problems with file and line. Do not edit files.",
    ),
];

/// Built-in templates, overridden or extended by the user's.
pub fn templates(user: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut all: BTreeMap<String, String> = BUILT_IN
        .iter()
        .map(|(name, text)| (name.to_string(), text.to_string()))
        .collect();
    all.extend(user.clone());
    all
}

pub fn render(user: &BTreeMap<String, String>, name: &str, task: &str) -> Result<String> {
    let all = templates(user);
    let template = all
        .get(name)
        .ok_or_else(|| Error::NotFound(format!("template {name:?}")))?;
    Ok(if template.contains(TASK) {
        template.replace(TASK, task)
    } else {
        format!("{template}\n{task}")
    })
}

/// Keeps line breaks and drops every other control character.
pub fn clean(text: &str) -> Result<String> {
    let cleaned: String = text
        .chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .filter(|&c| c == '\n' || (!c.is_control() && !is_bidi_control(c)))
        .collect();
    let cleaned = cleaned.trim().to_string();
    if cleaned.is_empty() || cleaned.chars().count() > MAX_PROMPT {
        return Err(Error::invalid("a prompt needs 1 to 16000 characters"));
    }
    Ok(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_templates_override_and_cleaning_removes_keys() {
        let user = BTreeMap::from([("bugfix".to_string(), "Arregla".to_string())]);
        assert_eq!(render(&user, "bugfix", "x").unwrap(), "Arregla\nx");
        assert!(
            render(&user, "feature", "y")
                .unwrap()
                .contains("Implement: y")
        );
        assert!(render(&user, "nope", "y").is_err());
        assert_eq!(clean("a\r\nb\x1b[201~\x03").unwrap(), "a\nb[201~");
        assert!(clean("\x1b").is_err());
    }
}
