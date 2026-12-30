use std::collections::BTreeMap;

use atalaya_core::model::*;
use atalaya_core::protocol::Request;
use atalaya_tui::app::{App, Effect, Layout, Mode, Pane};
use atalaya_tui::keys::Keymap;
use atalaya_tui::ui;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn tab(id: i64, name: &str, state: AgentState) -> TabInfo {
    TabInfo {
        tab: Tab {
            id,
            space_id: 1,
            name: name.into(),
            agent: Some(AgentKind::Claude),
            command: vec!["claude".into()],
        },
        running: true,
        exit_code: None,
        state,
    }
}

fn app() -> App {
    let mut app = App::new(Keymap::new(&BTreeMap::new()).unwrap());
    app.set_spaces(vec![SpaceInfo {
        space: Space {
            id: 1,
            repo: "demo".into(),
            name: "demo/feature-x".into(),
            branch: "feature/x".into(),
            path: "/w".into(),
            base: None,
        },
        notes: Vec::new(),
        tabs: vec![
            tab(1, "claude", AgentState::Blocked),
            tab(2, "codex", AgentState::Working),
        ],
    }]);
    app
}

fn render(app: &mut App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    terminal.draw(|f| ui::draw(f, app)).unwrap();
    let buffer = terminal.backend().buffer();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn press(app: &mut App, code: KeyCode) -> Vec<Effect> {
    app.key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn typed(app: &mut App, text: &str) {
    for c in text.chars() {
        press(app, KeyCode::Char(c));
    }
}

#[test]
fn sidebar_shows_spaces_tabs_and_states() {
    let screen = render(&mut app());
    for expected in ["demo/feature-x", "◆ claude", "● codex", "COMMAND", "? help"] {
        assert!(screen.contains(expected), "{expected}\n{screen}");
    }
}

#[test]
fn opening_splitting_and_typing() {
    let mut app = app();
    press(&mut app, KeyCode::Char('j'));
    assert_eq!(press(&mut app, KeyCode::Enter), [Effect::Attach(1)]);
    assert_eq!(app.mode, Mode::Terminal);
    assert_eq!(
        press(&mut app, KeyCode::Char('j')),
        [Effect::Send(1, b"j".to_vec())]
    );

    app.key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
    press(&mut app, KeyCode::Char('j'));
    assert_eq!(press(&mut app, KeyCode::Char('v')), [Effect::Attach(2)]);
    assert_eq!(
        app.layout(),
        Layout {
            tabs: vec![1, 2],
            focus: 1,
            stacked: false
        }
    );
    let screen = render(&mut app);
    assert!(screen.contains("demo/feature-x · claude") && screen.contains("· codex"));
}

#[test]
fn layout_is_restored_without_vanished_tabs() {
    let mut app = app();
    let effects = app.restore(&Layout {
        tabs: vec![9, 2],
        focus: 1,
        stacked: true,
    });
    assert_eq!(effects, [Effect::Attach(2)]);
    assert_eq!((app.panes.len(), app.focus), (1, 0));
}

#[test]
fn hostile_output_stays_inside_its_pane() {
    let mut app = app();
    let mut pane = Pane::new(1);
    pane.parser
        .process(b"\x1b]0;owned\x07\x1b]52;c;ZXZpbA==\x07visible\x1b[2;1Hsecond \xe2\x80\xae text");
    app.panes.push(pane);
    let screen = render(&mut app);
    assert!(screen.contains("visible"));
    assert!(!screen.contains("owned") && !screen.contains("ZXZp"));
    assert!(!screen.contains('\x1b') && !screen.contains('\u{202E}'));
}

#[test]
fn palette_runs_commands_and_prompts_build_requests() {
    let mut app = app();
    press(&mut app, KeyCode::Char(':'));
    typed(&mut app, "new space");
    assert!(render(&mut app).contains("New space"));
    press(&mut app, KeyCode::Enter);
    typed(&mut app, "demo topic codex");
    let effects = press(&mut app, KeyCode::Enter);
    assert!(matches!(
        &effects[..],
        [
            Effect::Call(Request::SpaceCreate { .. }),
            Effect::Call(Request::TabNew {
                agent: Some(AgentKind::Codex),
                ..
            })
        ]
    ));
}

#[test]
fn destructive_commands_ask_first() {
    let mut app = app();
    press(&mut app, KeyCode::Char('D'));
    assert!(press(&mut app, KeyCode::Char('n')).is_empty());
    press(&mut app, KeyCode::Char('D'));
    assert!(matches!(
        &press(&mut app, KeyCode::Char('y'))[..],
        [Effect::Call(Request::SpaceRemove { .. })]
    ));
}

#[test]
fn search_finds_older_lines_first() {
    let mut app = app();
    app.open_search("error: one\nfine\nerror: two\nfine");
    typed(&mut app, "error");
    let Mode::Search { hit, .. } = app.mode else {
        panic!()
    };
    assert_eq!(hit, 2);
    press(&mut app, KeyCode::Enter);
    let Mode::Search { hit, .. } = app.mode else {
        panic!()
    };
    assert_eq!(hit, 0);
    assert!(render(&mut app).contains("error: one"));
}
