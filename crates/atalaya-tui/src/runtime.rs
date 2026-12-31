//! I/O of the interface: the daemon connection, one thread per visible pane
//! and the terminal events.

use std::collections::HashMap;
use std::io::stdout;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

use atalaya_core::client::Client;
use atalaya_core::config::{MAX_SCROLLBACK, UserConfig};
use atalaya_core::github::PullRequest;
use atalaya_core::model::SpaceInfo;
use atalaya_core::paths::Paths;
use atalaya_core::protocol::{Event, Request, Size, decode, encode};
use atalaya_core::{Error, Result};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event as Input, MouseButton, MouseEventKind,
};
use ratatui::crossterm::execute;

use crate::app::{App, Effect, Layout};
use crate::keys::Keymap;
use crate::ui;

const POLL: Duration = Duration::from_millis(20);
const REFRESH: Duration = Duration::from_millis(500);

type PaneEvent = (i64, Arc<AtomicBool>, Event);

struct Runtime {
    paths: Paths,
    client: Client,
    app: App,
    /// Cancels the reader of each attached tab.
    readers: HashMap<i64, Arc<AtomicBool>>,
    events: SyncSender<PaneEvent>,
    incoming: Receiver<PaneEvent>,
}

pub fn run(paths: Paths) -> Result<()> {
    let config = UserConfig::load(&paths.user_config())?;
    let app = App::new(Keymap::new(&config.keys)?);
    let client = Client::connect_or_start(&paths)?;
    // Bounded: a flooding program slows its reader, not the interface.
    let (events, incoming) = sync_channel(256);
    let mut runtime = Runtime {
        paths,
        client,
        app,
        readers: HashMap::new(),
        events,
        incoming,
    };

    runtime.refresh()?;
    let saved = std::fs::read(runtime.layout_path())
        .ok()
        .and_then(|b| serde_json::from_slice::<Layout>(&b).ok())
        .unwrap_or_default();
    let effects = runtime.app.restore(&saved);

    let mut terminal = ratatui::init();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableBracketedPaste, DisableMouseCapture);
        previous(info);
    }));
    let _ = execute!(stdout(), EnableBracketedPaste, EnableMouseCapture);
    let result = runtime
        .perform(effects)
        .and_then(|_| runtime.event_loop(&mut terminal));
    let _ = execute!(stdout(), DisableBracketedPaste, DisableMouseCapture);
    ratatui::restore();
    runtime.save_layout();
    result
}

impl Runtime {
    fn layout_path(&self) -> std::path::PathBuf {
        self.paths.data_dir.join("tui.json")
    }

    fn save_layout(&self) {
        if let Ok(bytes) = serde_json::to_vec(&self.app.layout()) {
            let _ = std::fs::write(self.layout_path(), bytes);
        }
    }

    fn event_loop(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        let mut refreshed = Instant::now();
        let mut dirty = true;
        loop {
            if dirty {
                terminal.draw(|frame| ui::draw(frame, &mut self.app))?;
                dirty = false;
                let effects = self.resizes();
                if !effects.is_empty() {
                    self.perform(effects)?;
                }
            }
            if event::poll(POLL)? {
                // Drain everything pending before drawing once.
                loop {
                    let effects = match event::read()? {
                        Input::Key(key) => self.app.key(key),
                        Input::Paste(text) => self.app.paste(&text),
                        Input::Mouse(mouse)
                            if mouse.kind == MouseEventKind::Down(MouseButton::Left) =>
                        {
                            self.app.click(mouse.column, mouse.row)
                        }
                        _ => Vec::new(),
                    };
                    dirty = true;
                    if self.perform(effects)? {
                        return Ok(());
                    }
                    if !event::poll(Duration::ZERO)? {
                        break;
                    }
                }
            }
            for _ in 0..512 {
                let Ok((tab, cancelled, event)) = self.incoming.try_recv() else {
                    break;
                };
                if cancelled.load(Ordering::Relaxed) {
                    continue;
                }
                dirty |= self.pane_event(tab, event);
            }
            if refreshed.elapsed() >= REFRESH {
                refreshed = Instant::now();
                dirty |= self.refresh()?;
                self.drop_closed();
            }
        }
    }

    fn pane_event(&mut self, tab: i64, event: Event) -> bool {
        let Some(pane) = self.app.panes.iter_mut().find(|p| p.tab == tab) else {
            return false;
        };
        match event {
            Event::Snapshot { size, data } => {
                pane.parser = vt100::Parser::new(size.rows, size.cols, 0);
                pane.size = size;
                pane.parser.process(&decode(&data).unwrap_or_default());
            }
            Event::Output { data } => pane.parser.process(&decode(&data).unwrap_or_default()),
            Event::Exit { .. } => pane.exited = true,
            Event::Ping => return false,
        }
        true
    }

    fn refresh(&mut self) -> Result<bool> {
        let spaces: Vec<SpaceInfo> = self.client.call(Request::SpaceList)?;
        let changed = spaces != self.app.spaces;
        if changed {
            self.app.set_spaces(spaces);
        }
        Ok(changed)
    }

    fn resizes(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        for (pane, &area) in self.app.panes.iter_mut().zip(&self.app.areas.panes) {
            let (rows, cols) = ui::inner(area);
            let size = Size { rows, cols }.clamped();
            if size != pane.size {
                pane.size = size;
                pane.parser.screen_mut().set_size(size.rows, size.cols);
                effects.push(Effect::Resize(pane.tab, size));
            }
        }
        effects
    }

    /// Stops the readers of panes that are no longer visible.
    fn drop_closed(&mut self) {
        let visible: Vec<i64> = self.app.panes.iter().map(|p| p.tab).collect();
        self.readers.retain(|tab, cancelled| {
            let keep = visible.contains(tab);
            if !keep {
                cancelled.store(true, Ordering::Relaxed);
            }
            keep
        });
    }

    fn attach(&mut self, tab: i64) {
        if let Some(previous) = self.readers.remove(&tab) {
            previous.store(true, Ordering::Relaxed);
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        self.readers.insert(tab, cancelled.clone());
        // Sized by the next draw.
        if let Some(pane) = self.app.panes.iter_mut().find(|p| p.tab == tab) {
            pane.size = Size { rows: 0, cols: 0 };
        }
        let paths = self.paths.clone();
        let events = self.events.clone();
        thread::spawn(move || {
            // A lagging viewer is disconnected by the daemon; attach again.
            while !cancelled.load(Ordering::Relaxed) {
                let Ok(stream) = Client::connect(&paths).and_then(|c| c.attach(tab)) else {
                    break;
                };
                for event in stream {
                    if cancelled.load(Ordering::Relaxed) {
                        return;
                    }
                    let Ok(event) = event else { break };
                    let ended = matches!(event, Event::Exit { .. });
                    if events.send((tab, cancelled.clone(), event)).is_err() || ended {
                        return;
                    }
                }
                thread::sleep(Duration::from_millis(100));
            }
        });
    }

    /// Returns true when the interface should close. A refused request is
    /// shown to the user; a broken connection ends the interface.
    fn perform(&mut self, effects: Vec<Effect>) -> Result<bool> {
        let mut changed = false;
        for effect in effects {
            let result = match effect {
                Effect::Quit => return Ok(true),
                Effect::Attach(tab) => {
                    self.attach(tab);
                    Ok(())
                }
                Effect::Send(tab, bytes) => self.client.call::<()>(Request::TabSend {
                    tab,
                    data: encode(&bytes),
                }),
                Effect::Resize(tab, size) => {
                    self.client.call::<()>(Request::TabResize { tab, size })
                }
                Effect::Search(tab) => self
                    .client
                    .call::<serde_json::Value>(Request::TabRead {
                        tab,
                        lines: Some(MAX_SCROLLBACK),
                    })
                    .map(|v| self.app.open_search(v["text"].as_str().unwrap_or(""))),
                Effect::PullRequest(space) => self
                    .client
                    .call::<Option<PullRequest>>(Request::SpacePr { space })
                    .map(|pr| {
                        self.app.message = Some(match pr {
                            Some(pr) => format!(
                                "PR #{} {} · checks {}✓ {}✗ {}… · {}",
                                pr.number,
                                pr.state.to_lowercase(),
                                pr.checks.passed,
                                pr.checks.failed,
                                pr.checks.pending,
                                pr.url
                            ),
                            None => "no pull request".into(),
                        });
                    }),
                Effect::Call(request) => {
                    changed = true;
                    // Paths typed here are relative to where the TUI started.
                    let request = match request {
                        Request::RepoAdd { path, name } => Request::RepoAdd {
                            path: path.canonicalize().unwrap_or(path),
                            name,
                        },
                        other => other,
                    };
                    self.client.call::<serde_json::Value>(request).map(|value| {
                        let notes: Vec<&str> = value["notes"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|n| n.as_str())
                            .collect();
                        if !notes.is_empty() {
                            self.app.message = Some(notes.join(" · "));
                        }
                    })
                }
            };
            match result {
                Ok(()) => {}
                Err(Error::Remote { message, .. }) => {
                    self.app.message = Some(message);
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        if changed {
            self.refresh()?;
        }
        self.drop_closed();
        Ok(false)
    }
}
