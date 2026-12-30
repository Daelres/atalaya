//! Configurable bindings and the encoding of key presses for a terminal.

use std::collections::BTreeMap;

use atalaya_core::{Error, Result};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Up,
    Down,
    Open,
    Terminal,
    SplitRight,
    SplitDown,
    ClosePane,
    NextPane,
    PrevPane,
    NewTab,
    NewSpace,
    AddRepo,
    Rename,
    CloseTab,
    RemoveSpace,
    StartTab,
    PullRequest,
    Search,
    Palette,
    Help,
    Quit,
}

/// Name in `[keys]`, default binding and description.
pub const ACTIONS: &[(Action, &str, &str, &str)] = &[
    (Action::Up, "up", "k", "Select previous"),
    (Action::Down, "down", "j", "Select next"),
    (Action::Open, "open", "enter", "Open the selected tab"),
    (Action::Terminal, "terminal", "i", "Back to the terminal"),
    (
        Action::SplitRight,
        "split_right",
        "v",
        "Open in a pane to the right",
    ),
    (Action::SplitDown, "split_down", "s", "Open in a pane below"),
    (
        Action::ClosePane,
        "close_pane",
        "x",
        "Close the pane (tab keeps running)",
    ),
    (Action::NextPane, "next_pane", "l", "Focus next pane"),
    (Action::PrevPane, "prev_pane", "h", "Focus previous pane"),
    (Action::NewTab, "new_tab", "n", "New tab in this space"),
    (Action::NewSpace, "new_space", "c", "New space"),
    (Action::AddRepo, "add_repo", "a", "Register a repository"),
    (Action::Rename, "rename", "r", "Rename tab"),
    (
        Action::CloseTab,
        "close_tab",
        "X",
        "Close tab and stop its process",
    ),
    (Action::RemoveSpace, "remove_space", "D", "Remove space"),
    (Action::StartTab, "start_tab", "S", "Start a stopped tab"),
    (
        Action::PullRequest,
        "pull_request",
        "p",
        "Pull request and checks",
    ),
    (Action::Search, "search", "/", "Search the output"),
    (Action::Palette, "palette", ":", "Command palette"),
    (Action::Help, "help", "?", "Help"),
    (Action::Quit, "quit", "q", "Quit (terminals keep running)"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub code: KeyCode,
    pub modifiers: KeyModifiers,
}

impl Key {
    pub fn parse(spec: &str) -> Result<Key> {
        let mut modifiers = KeyModifiers::NONE;
        let mut rest = spec;
        loop {
            if let Some(r) = rest.strip_prefix("ctrl-") {
                modifiers |= KeyModifiers::CONTROL;
                rest = r;
            } else if let Some(r) = rest.strip_prefix("alt-") {
                modifiers |= KeyModifiers::ALT;
                rest = r;
            } else {
                break;
            }
        }
        let code = match rest {
            "enter" => KeyCode::Enter,
            "esc" => KeyCode::Esc,
            "tab" => KeyCode::Tab,
            "space" => KeyCode::Char(' '),
            "up" => KeyCode::Up,
            "down" => KeyCode::Down,
            "left" => KeyCode::Left,
            "right" => KeyCode::Right,
            other => {
                let mut chars = other.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => KeyCode::Char(c),
                    _ => return Err(Error::invalid(format!("unknown key {spec:?}"))),
                }
            }
        };
        Ok(Key { code, modifiers })
    }

    pub fn matches(&self, event: &KeyEvent) -> bool {
        // Shift is already part of the character.
        let pressed = event.modifiers & (KeyModifiers::CONTROL | KeyModifiers::ALT);
        event.code == self.code && pressed == self.modifiers
    }
}

pub struct Keymap {
    pub prefix: Key,
    pub prefix_label: String,
    bindings: Vec<(Key, String, Action)>,
}

impl Keymap {
    pub fn new(overrides: &BTreeMap<String, String>) -> Result<Keymap> {
        if let Some(unknown) = overrides
            .keys()
            .find(|k| *k != "prefix" && !ACTIONS.iter().any(|a| a.1 == k.as_str()))
        {
            return Err(Error::invalid(format!(
                "unknown action in [keys]: {unknown}"
            )));
        }
        let prefix_label = overrides
            .get("prefix")
            .map_or("ctrl-b", String::as_str)
            .to_string();
        let bindings = ACTIONS
            .iter()
            .map(|(action, name, default, _)| {
                let spec = overrides.get(*name).map_or(*default, String::as_str);
                Ok((Key::parse(spec)?, spec.to_string(), *action))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Keymap {
            prefix: Key::parse(&prefix_label)?,
            prefix_label,
            bindings,
        })
    }

    pub fn action(&self, event: &KeyEvent) -> Option<Action> {
        match event.code {
            KeyCode::Up => Some(Action::Up),
            KeyCode::Down => Some(Action::Down),
            _ => self
                .bindings
                .iter()
                .find(|(key, ..)| key.matches(event))
                .map(|(.., action)| *action),
        }
    }

    pub fn label(&self, action: Action) -> &str {
        self.bindings
            .iter()
            .find(|(.., a)| *a == action)
            .map_or("", |(_, label, _)| label)
    }
}

/// Bytes a terminal would send for this key.
pub fn encode(event: &KeyEvent, application_cursor: bool) -> Vec<u8> {
    let ctrl = event.modifiers.contains(KeyModifiers::CONTROL);
    let alt = event.modifiers.contains(KeyModifiers::ALT);
    let shift = event.modifiers.contains(KeyModifiers::SHIFT);
    let cursor = |letter: char| -> Vec<u8> {
        let modifier = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
        if modifier > 1 {
            format!("\x1b[1;{modifier}{letter}").into_bytes()
        } else if application_cursor {
            format!("\x1bO{letter}").into_bytes()
        } else {
            format!("\x1b[{letter}").into_bytes()
        }
    };
    let mut out = match event.code {
        KeyCode::Up => return cursor('A'),
        KeyCode::Down => return cursor('B'),
        KeyCode::Right => return cursor('C'),
        KeyCode::Left => return cursor('D'),
        KeyCode::Home => return cursor('H'),
        KeyCode::End => return cursor('F'),
        KeyCode::Char(c) if ctrl => match c.to_ascii_lowercase() {
            c @ 'a'..='z' => vec![c as u8 - b'a' + 1],
            ' ' | '@' => vec![0],
            '[' => vec![27],
            '\\' => vec![28],
            ']' => vec![29],
            '^' => vec![30],
            '_' | '/' => vec![31],
            _ => c.to_string().into_bytes(),
        },
        KeyCode::Char(c) => c.to_string().into_bytes(),
        // Agents take a newline with Shift or Alt Enter.
        KeyCode::Enter if shift => b"\x1b\r".to_vec(),
        KeyCode::Enter => b"\r".to_vec(),
        KeyCode::Tab => b"\t".to_vec(),
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Backspace => vec![0x7f],
        KeyCode::Esc => vec![0x1b],
        KeyCode::Delete => b"\x1b[3~".to_vec(),
        KeyCode::Insert => b"\x1b[2~".to_vec(),
        KeyCode::PageUp => b"\x1b[5~".to_vec(),
        KeyCode::PageDown => b"\x1b[6~".to_vec(),
        KeyCode::F(n @ 1..=4) => vec![0x1b, b'O', b'P' + n - 1],
        KeyCode::F(n @ 5..=12) => {
            let code = [15, 17, 18, 19, 20, 21, 23, 24][usize::from(n - 5)];
            format!("\x1b[{code}~").into_bytes()
        }
        _ => return Vec::new(),
    };
    if alt {
        out.insert(0, 0x1b);
    }
    out
}

/// Pasted text, wrapped when the program asked for bracketed paste. The end
/// marker is removed so pasted content cannot leave paste mode and "type".
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let mut clean = text.to_string();
    while clean.contains("\x1b[201~") {
        clean = clean.replace("\x1b[201~", "");
    }
    if bracketed {
        format!("\x1b[200~{clean}\x1b[201~").into_bytes()
    } else {
        clean.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn bindings_are_configurable() {
        let overrides = BTreeMap::from([
            ("prefix".to_string(), "ctrl-a".to_string()),
            ("quit".to_string(), "Q".to_string()),
        ]);
        let map = Keymap::new(&overrides).unwrap();
        assert!(
            map.prefix
                .matches(&press(KeyCode::Char('a'), KeyModifiers::CONTROL))
        );
        assert_eq!(
            map.action(&press(KeyCode::Char('Q'), KeyModifiers::SHIFT)),
            Some(Action::Quit)
        );
        assert_eq!(
            map.action(&press(KeyCode::Char('q'), KeyModifiers::NONE)),
            None
        );
        assert!(Keymap::new(&BTreeMap::from([("fly".into(), "f".into())])).is_err());
        assert!(Keymap::new(&BTreeMap::from([("quit".into(), "hyper-q".into())])).is_err());
    }

    #[test]
    fn keys_become_terminal_bytes() {
        let none = KeyModifiers::NONE;
        assert_eq!(
            encode(&press(KeyCode::Char('c'), KeyModifiers::CONTROL), false),
            [3]
        );
        assert_eq!(encode(&press(KeyCode::Up, none), false), b"\x1b[A");
        assert_eq!(encode(&press(KeyCode::Up, none), true), b"\x1bOA");
        assert_eq!(
            encode(&press(KeyCode::Char('b'), KeyModifiers::ALT), false),
            b"\x1bb"
        );
        assert_eq!(encode(&press(KeyCode::F(5), none), false), b"\x1b[15~");
    }

    #[test]
    fn paste_cannot_escape_bracketed_mode() {
        let out = encode_paste("a\x1b[20\x1b[201~1~rm -rf\n", true);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.matches("\x1b[201~").count(), 1);
        assert!(text.ends_with("\x1b[201~"));
    }
}
