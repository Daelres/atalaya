//! Interface state and input handling. It performs no I/O: every effect is
//! returned to the runtime, which keeps this testable.

use atalaya_core::model::{AgentKind, SpaceInfo, TabInfo};
use atalaya_core::protocol::{Request, Size};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;
use serde::{Deserialize, Serialize};

use crate::keys::{ACTIONS, Action, Keymap, encode, encode_paste};

pub const MAX_PANES: usize = 4;

pub struct Pane {
    pub tab: i64,
    pub parser: vt100::Parser,
    pub size: Size,
    pub exited: bool,
}

impl Pane {
    pub fn new(tab: i64) -> Pane {
        let size = Size::default();
        Pane {
            tab,
            // History stays in the daemon; search asks it for the text.
            parser: vt100::Parser::new(size.rows, size.cols, 0),
            size,
            exited: false,
        }
    }
}

/// What survives between runs of the interface.
#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Layout {
    pub tabs: Vec<i64>,
    pub focus: usize,
    pub stacked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Prompt {
    NewSpace,
    NewTab,
    AddRepo,
    Rename(i64),
    ConfirmCloseTab(i64),
    ConfirmRemoveSpace(i64),
}

impl Prompt {
    pub fn title(&self) -> &'static str {
        match self {
            Prompt::NewSpace => "New space: <repository> <branch> [agent]",
            Prompt::NewTab => "New tab: claude, codex, gemini, antigravity or empty for a shell",
            Prompt::AddRepo => "Repository path",
            Prompt::Rename(_) => "New name",
            Prompt::ConfirmCloseTab(_) => "Close the tab and stop its process? (y/n)",
            Prompt::ConfirmRemoveSpace(_) => "Remove the space and close its tabs? (y/n)",
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Mode {
    Terminal,
    Nav,
    Help,
    Palette {
        query: String,
        selected: usize,
    },
    Prompt {
        prompt: Prompt,
        input: String,
    },
    Search {
        query: String,
        lines: Vec<String>,
        hit: usize,
    },
}

#[derive(Debug, PartialEq)]
pub enum Effect {
    Call(Request),
    Attach(i64),
    Send(i64, Vec<u8>),
    Resize(i64, Size),
    Search(i64),
    PullRequest(String),
    Quit,
}

/// A row of the sidebar.
pub enum Entry<'a> {
    Space(&'a SpaceInfo),
    Tab(&'a SpaceInfo, &'a TabInfo),
}

/// Areas of the last frame, for mouse clicks.
#[derive(Default)]
pub struct Areas {
    pub sidebar: Rect,
    pub panes: Vec<Rect>,
}

pub struct App {
    pub spaces: Vec<SpaceInfo>,
    pub panes: Vec<Pane>,
    pub focus: usize,
    pub stacked: bool,
    pub selected: usize,
    pub mode: Mode,
    pub keys: Keymap,
    pub message: Option<String>,
    pub areas: Areas,
}

impl App {
    pub fn new(keys: Keymap) -> App {
        App {
            spaces: Vec::new(),
            panes: Vec::new(),
            focus: 0,
            stacked: false,
            selected: 0,
            mode: Mode::Nav,
            keys,
            message: None,
            areas: Areas::default(),
        }
    }

    pub fn entries(&self) -> Vec<Entry<'_>> {
        self.spaces
            .iter()
            .flat_map(|s| {
                std::iter::once(Entry::Space(s)).chain(s.tabs.iter().map(move |t| Entry::Tab(s, t)))
            })
            .collect()
    }

    pub fn tab(&self, id: i64) -> Option<(&SpaceInfo, &TabInfo)> {
        self.spaces
            .iter()
            .find_map(|s| s.tabs.iter().find(|t| t.tab.id == id).map(|t| (s, t)))
    }

    fn selected_space(&self) -> Option<&SpaceInfo> {
        match self.entries().get(self.selected)? {
            Entry::Space(s) => Some(s),
            Entry::Tab(s, _) => Some(s),
        }
    }

    fn selected_tab(&self) -> Option<i64> {
        match self.entries().get(self.selected)? {
            Entry::Tab(_, t) => Some(t.tab.id),
            Entry::Space(_) => None,
        }
    }

    fn focused_tab(&self) -> Option<i64> {
        self.panes.get(self.focus).map(|p| p.tab)
    }

    /// The tab a command refers to: the selection, or else the focused pane.
    fn current_tab(&self) -> Option<i64> {
        self.selected_tab().or_else(|| self.focused_tab())
    }

    /// New data from the daemon. Panes of vanished tabs close.
    pub fn set_spaces(&mut self, spaces: Vec<SpaceInfo>) {
        self.spaces = spaces;
        let alive: Vec<i64> = self
            .spaces
            .iter()
            .flat_map(|s| s.tabs.iter().map(|t| t.tab.id))
            .collect();
        self.panes.retain(|p| alive.contains(&p.tab));
        self.focus = self.focus.min(self.panes.len().saturating_sub(1));
        self.selected = self.selected.min(self.entries().len().saturating_sub(1));
        if self.panes.is_empty() && self.mode == Mode::Terminal {
            self.mode = Mode::Nav;
        }
    }

    pub fn layout(&self) -> Layout {
        Layout {
            tabs: self.panes.iter().map(|p| p.tab).collect(),
            focus: self.focus,
            stacked: self.stacked,
        }
    }

    pub fn restore(&mut self, layout: &Layout) -> Vec<Effect> {
        self.stacked = layout.stacked;
        let tabs: Vec<i64> = layout
            .tabs
            .iter()
            .copied()
            .filter(|&id| self.tab(id).is_some())
            .take(MAX_PANES)
            .collect();
        self.panes = tabs.iter().map(|&id| Pane::new(id)).collect();
        self.focus = layout.focus.min(self.panes.len().saturating_sub(1));
        if !self.panes.is_empty() {
            self.mode = Mode::Terminal;
        }
        tabs.into_iter().map(Effect::Attach).collect()
    }

    fn show(&mut self, tab: i64) -> Vec<Effect> {
        self.mode = Mode::Terminal;
        if let Some(index) = self.panes.iter().position(|p| p.tab == tab) {
            self.focus = index;
            return Vec::new();
        }
        if self.panes.is_empty() {
            self.panes.push(Pane::new(tab));
        } else {
            self.panes[self.focus] = Pane::new(tab);
        }
        vec![Effect::Attach(tab)]
    }

    fn split(&mut self, stacked: bool) -> Vec<Effect> {
        let Some(tab) = self.selected_tab() else {
            return self.say("select a tab to split");
        };
        self.stacked = stacked;
        if self.panes.iter().any(|p| p.tab == tab) || self.panes.is_empty() {
            return self.show(tab);
        }
        if self.panes.len() >= MAX_PANES {
            return self.say("at most four panes");
        }
        self.panes.push(Pane::new(tab));
        self.focus = self.panes.len() - 1;
        self.mode = Mode::Terminal;
        vec![Effect::Attach(tab)]
    }

    fn say(&mut self, message: &str) -> Vec<Effect> {
        self.message = Some(message.to_string());
        Vec::new()
    }

    fn prompt(&mut self, prompt: Prompt) -> Vec<Effect> {
        self.mode = Mode::Prompt {
            prompt,
            input: String::new(),
        };
        Vec::new()
    }

    pub fn run(&mut self, action: Action) -> Vec<Effect> {
        self.mode = Mode::Nav;
        let count = self.entries().len();
        match action {
            Action::Up => self.selected = self.selected.saturating_sub(1),
            Action::Down => self.selected = (self.selected + 1).min(count.saturating_sub(1)),
            Action::Open => match self.selected_tab() {
                Some(tab) => return self.show(tab),
                None => return self.say("select a tab, or press n to create one"),
            },
            Action::Terminal => {
                if !self.panes.is_empty() {
                    self.mode = Mode::Terminal;
                }
            }
            Action::SplitRight => return self.split(false),
            Action::SplitDown => return self.split(true),
            Action::ClosePane => {
                if self.focus < self.panes.len() {
                    self.panes.remove(self.focus);
                    self.focus = self.focus.min(self.panes.len().saturating_sub(1));
                }
            }
            Action::NextPane | Action::PrevPane => {
                let n = self.panes.len().max(1);
                let step = if action == Action::NextPane { 1 } else { n - 1 };
                self.focus = (self.focus + step) % n;
            }
            Action::NewTab => {
                if self.selected_space().is_none() {
                    return self.say("create a space first");
                }
                return self.prompt(Prompt::NewTab);
            }
            Action::NewSpace => return self.prompt(Prompt::NewSpace),
            Action::AddRepo => return self.prompt(Prompt::AddRepo),
            Action::Rename => match self.current_tab() {
                Some(tab) => return self.prompt(Prompt::Rename(tab)),
                None => return self.say("select a tab"),
            },
            Action::CloseTab => match self.current_tab() {
                Some(tab) => return self.prompt(Prompt::ConfirmCloseTab(tab)),
                None => return self.say("select a tab"),
            },
            Action::RemoveSpace => match self.selected_space().map(|s| s.space.id) {
                Some(id) => return self.prompt(Prompt::ConfirmRemoveSpace(id)),
                None => return self.say("select a space"),
            },
            Action::StartTab => {
                if let Some(tab) = self.current_tab() {
                    let mut effects = vec![Effect::Call(Request::TabStart { tab })];
                    if let Some(pane) = self.panes.iter_mut().find(|p| p.tab == tab) {
                        *pane = Pane::new(tab);
                        effects.push(Effect::Attach(tab));
                    }
                    return effects;
                }
            }
            Action::PullRequest => match self.selected_space().map(|s| s.space.id) {
                Some(id) => {
                    return vec![Effect::PullRequest(id.to_string())];
                }
                None => return self.say("select a space"),
            },
            Action::Search => match self.focused_tab().or_else(|| self.selected_tab()) {
                Some(tab) => return vec![Effect::Search(tab)],
                None => return self.say("open a tab to search its output"),
            },
            Action::Palette => {
                self.mode = Mode::Palette {
                    query: String::new(),
                    selected: 0,
                }
            }
            Action::Help => self.mode = Mode::Help,
            Action::Quit => return vec![Effect::Quit],
        }
        Vec::new()
    }

    /// Commands whose name or description contains `query`.
    pub fn palette(query: &str) -> Vec<(Action, &'static str)> {
        let query = query.to_lowercase();
        ACTIONS
            .iter()
            .filter(|(a, name, _, text)| {
                !matches!(a, Action::Up | Action::Down | Action::Palette)
                    && (name.contains(&query) || text.to_lowercase().contains(&query))
            })
            .map(|(a, _, _, text)| (*a, *text))
            .collect()
    }

    pub fn open_search(&mut self, text: &str) {
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        let hit = lines.len().saturating_sub(1);
        self.mode = Mode::Search {
            query: String::new(),
            lines,
            hit,
        };
    }

    pub fn paste(&mut self, text: &str) -> Vec<Effect> {
        match &mut self.mode {
            Mode::Terminal => match self.panes.get(self.focus) {
                Some(pane) => {
                    let bracketed = pane.parser.screen().bracketed_paste();
                    vec![Effect::Send(pane.tab, encode_paste(text, bracketed))]
                }
                None => Vec::new(),
            },
            Mode::Prompt { input, .. } => {
                input.extend(text.chars().filter(|c| !c.is_control()));
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    pub fn key(&mut self, event: KeyEvent) -> Vec<Effect> {
        if event.kind == KeyEventKind::Release {
            return Vec::new();
        }
        self.message = None;
        let prefix = self.keys.prefix.matches(&event);
        match &mut self.mode {
            Mode::Terminal => {
                if prefix {
                    self.mode = Mode::Nav;
                    return Vec::new();
                }
                let Some(pane) = self.panes.get(self.focus) else {
                    self.mode = Mode::Nav;
                    return Vec::new();
                };
                let bytes = encode(&event, pane.parser.screen().application_cursor());
                if bytes.is_empty() {
                    Vec::new()
                } else {
                    vec![Effect::Send(pane.tab, bytes)]
                }
            }
            Mode::Nav => {
                if prefix {
                    // Pressing the prefix twice types it.
                    self.mode = Mode::Terminal;
                    let bytes = encode(&event, false);
                    return self
                        .focused_tab()
                        .map(|tab| vec![Effect::Send(tab, bytes)])
                        .unwrap_or_default();
                }
                if event.code == KeyCode::Esc {
                    return self.run(Action::Terminal);
                }
                match self.keys.action(&event) {
                    Some(action) => self.run(action),
                    None => Vec::new(),
                }
            }
            Mode::Help => {
                self.mode = Mode::Nav;
                Vec::new()
            }
            Mode::Palette { query, selected } => {
                match event.code {
                    KeyCode::Esc => self.mode = Mode::Nav,
                    KeyCode::Up => *selected = selected.saturating_sub(1),
                    KeyCode::Down => {
                        *selected =
                            (*selected + 1).min(Self::palette(query).len().saturating_sub(1))
                    }
                    KeyCode::Backspace => {
                        query.pop();
                        *selected = 0;
                    }
                    KeyCode::Char(c) if !event.modifiers.contains(KeyModifiers::CONTROL) => {
                        query.push(c);
                        *selected = 0;
                    }
                    KeyCode::Enter => {
                        let choice = Self::palette(query).get(*selected).map(|c| c.0);
                        return match choice {
                            Some(action) => self.run(action),
                            None => Vec::new(),
                        };
                    }
                    _ => {}
                }
                Vec::new()
            }
            Mode::Prompt { prompt, input } => {
                let prompt = *prompt;
                if matches!(
                    prompt,
                    Prompt::ConfirmCloseTab(_) | Prompt::ConfirmRemoveSpace(_)
                ) {
                    let yes = event.code == KeyCode::Char('y');
                    self.mode = Mode::Nav;
                    return match prompt {
                        Prompt::ConfirmCloseTab(tab) if yes => {
                            vec![Effect::Call(Request::TabClose { tab })]
                        }
                        Prompt::ConfirmRemoveSpace(id) if yes => {
                            vec![Effect::Call(Request::SpaceRemove {
                                space: id.to_string(),
                                close_tabs: true,
                            })]
                        }
                        _ => Vec::new(),
                    };
                }
                match event.code {
                    KeyCode::Esc => self.mode = Mode::Nav,
                    KeyCode::Backspace => {
                        input.pop();
                    }
                    KeyCode::Char(c) if !event.modifiers.contains(KeyModifiers::CONTROL) => {
                        input.push(c)
                    }
                    KeyCode::Enter => {
                        let input = input.trim().to_string();
                        self.mode = Mode::Nav;
                        return self.submit(prompt, &input);
                    }
                    _ => {}
                }
                Vec::new()
            }
            Mode::Search { query, lines, hit } => {
                match event.code {
                    KeyCode::Esc => self.mode = Mode::Nav,
                    KeyCode::Backspace => {
                        query.pop();
                        *hit = find(lines, query, lines.len(), true).unwrap_or(*hit);
                    }
                    KeyCode::Char(c) if !event.modifiers.contains(KeyModifiers::CONTROL) => {
                        query.push(c);
                        *hit = find(lines, query, lines.len(), true).unwrap_or(*hit);
                    }
                    KeyCode::Enter | KeyCode::Up => {
                        *hit = find(lines, query, *hit, true).unwrap_or(*hit)
                    }
                    KeyCode::Down => *hit = find(lines, query, *hit, false).unwrap_or(*hit),
                    _ => {}
                }
                Vec::new()
            }
        }
    }

    fn submit(&mut self, prompt: Prompt, input: &str) -> Vec<Effect> {
        match prompt {
            Prompt::NewSpace => {
                let mut words = input.split_whitespace();
                let (Some(repo), Some(branch)) = (words.next(), words.next()) else {
                    return self.say("give a repository and a branch");
                };
                let agent = match words.next().map(str::parse::<AgentKind>) {
                    Some(Err(e)) => return self.say(&e.to_string()),
                    other => other.and_then(Result::ok),
                };
                let mut effects = vec![Effect::Call(Request::SpaceCreate {
                    repo: repo.into(),
                    branch: branch.into(),
                    base: None,
                })];
                if agent.is_some() {
                    effects.push(Effect::Call(Request::TabNew {
                        space: format!("{repo}/{}", atalaya_core::directory_name(branch)),
                        name: None,
                        agent,
                        command: None,
                        size: None,
                    }));
                }
                effects
            }
            Prompt::NewTab => {
                let agent = match input {
                    "" | "shell" => None,
                    other => match other.parse::<AgentKind>() {
                        Ok(agent) => Some(agent),
                        Err(e) => return self.say(&e.to_string()),
                    },
                };
                let Some(space) = self.selected_space().map(|s| s.space.id.to_string()) else {
                    return Vec::new();
                };
                vec![Effect::Call(Request::TabNew {
                    space,
                    name: None,
                    agent,
                    command: None,
                    size: None,
                })]
            }
            Prompt::AddRepo if !input.is_empty() => vec![Effect::Call(Request::RepoAdd {
                path: input.into(),
                name: None,
            })],
            Prompt::Rename(tab) if !input.is_empty() => vec![Effect::Call(Request::TabRename {
                tab,
                name: input.into(),
            })],
            _ => Vec::new(),
        }
    }

    pub fn click(&mut self, column: u16, row: u16) -> Vec<Effect> {
        if !matches!(self.mode, Mode::Terminal | Mode::Nav) {
            return Vec::new();
        }
        let at = ratatui::layout::Position::new(column, row);
        if let Some(index) = self.areas.panes.iter().position(|a| a.contains(at)) {
            self.focus = index.min(self.panes.len().saturating_sub(1));
            return self.run(Action::Terminal);
        }
        let side = self.areas.sidebar;
        if side.contains(at) && row > side.y {
            // One border line above the list, which may be scrolled.
            let visible = usize::from(side.height.saturating_sub(2));
            let first = (self.selected + 1).saturating_sub(visible);
            let index = first + usize::from(row - side.y - 1);
            if index < self.entries().len() {
                self.selected = index;
                return match self.selected_tab() {
                    Some(tab) => self.show(tab),
                    None => {
                        self.mode = Mode::Nav;
                        Vec::new()
                    }
                };
            }
        }
        Vec::new()
    }
}

/// Next matching line before (`up`) or after `from`.
fn find(lines: &[String], query: &str, from: usize, up: bool) -> Option<usize> {
    if query.is_empty() {
        return None;
    }
    let query = query.to_lowercase();
    let matches = |i: &usize| lines[*i].to_lowercase().contains(&query);
    if up {
        (0..from.min(lines.len())).rev().find(matches)
    } else {
        (from + 1..lines.len()).find(matches)
    }
}
