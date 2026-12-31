//! One PTY per tab. Memory is bounded: the only retained output is the parsed
//! screen plus a capped number of history lines.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use atalaya_core::ansi::OscLimiter;
use atalaya_core::model::{AgentKind, AgentState};
use atalaya_core::protocol::{Event, Size, encode};
use atalaya_core::status::{ACTIVITY_WINDOW, Tracker, detect};
use atalaya_core::{Error, Result, exec};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// Events a slow subscriber may lag behind before it is dropped.
const SUBSCRIBER_QUEUE: usize = 256;
/// Pending input chunks before a tab is considered not to be reading.
const INPUT_QUEUE: usize = 64;

/// Answers to terminal queries. Some agents block until they get them.
#[derive(Default)]
struct Replies(Vec<u8>);

impl vt100::Callbacks for Replies {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        _i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        let first = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (i1, c, first) {
            (None, 'n', 6) => {
                let (row, col) = screen.cursor_position();
                self.0
                    .extend(format!("\x1b[{};{}R", row + 1, col + 1).bytes());
            }
            (None, 'n', 5) => self.0.extend(b"\x1b[0n"),
            (None, 'c', 0) => self.0.extend(b"\x1b[?62;22c"),
            _ => {}
        }
    }
}

struct Screen {
    parser: vt100::Parser<Replies>,
    subscribers: Vec<SyncSender<Event>>,
    /// `Some` once the process ended.
    exit: Option<Option<u32>>,
    agent: Option<AgentKind>,
    tracker: Tracker,
    last_output: Instant,
}

impl Screen {
    fn broadcast(&mut self, event: &Event) {
        self.subscribers
            .retain(|s| s.try_send(event.clone()).is_ok());
    }
}

pub struct Terminal {
    screen: Arc<Mutex<Screen>>,
    input: SyncSender<Vec<u8>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    pid: Option<u32>,
}

pub struct Spawn<'a> {
    pub command: &'a [String],
    pub cwd: &'a Path,
    pub env: &'a [(&'a str, String)],
    pub size: Size,
    pub scrollback: usize,
    pub agent: Option<AgentKind>,
}

impl Terminal {
    pub fn spawn(spec: Spawn<'_>) -> Result<Arc<Terminal>> {
        let (program, args) = spec
            .command
            .split_first()
            .ok_or_else(|| Error::invalid("empty command"))?;
        let size = spec.size.clamped();
        let pair = native_pty_system()
            .openpty(pty_size(size))
            .map_err(pty_error)?;

        let mut builder = CommandBuilder::new(exec::resolve(program)?);
        for arg in args {
            builder.arg(arg);
        }
        builder.cwd(spec.cwd);
        builder.env("TERM", "xterm-256color");
        builder.env("COLORTERM", "truecolor");
        // cmd.exe would otherwise run a `node.bat` found in the worktree.
        #[cfg(windows)]
        builder.env("NoDefaultCurrentDirectoryInExePath", "1");
        for (key, value) in spec.env {
            builder.env(key, value);
        }

        let mut child = pair.slave.spawn_command(builder).map_err(pty_error)?;
        drop(pair.slave);
        let reader = pair.master.try_clone_reader().map_err(pty_error)?;
        let writer = pair.master.take_writer().map_err(pty_error)?;

        let screen = Arc::new(Mutex::new(Screen {
            parser: vt100::Parser::new_with_callbacks(
                size.rows,
                size.cols,
                spec.scrollback,
                Replies::default(),
            ),
            subscribers: Vec::new(),
            exit: None,
            agent: spec.agent,
            tracker: Tracker::new(spec.agent.is_some()),
            last_output: Instant::now(),
        }));
        let (input, input_rx) = sync_channel(INPUT_QUEUE);
        let terminal = Arc::new(Terminal {
            screen: screen.clone(),
            input: input.clone(),
            killer: Mutex::new(child.clone_killer()),
            pid: child.process_id(),
            master: Mutex::new(pair.master),
        });

        thread::spawn(move || write_input(writer, input_rx));
        let output = screen.clone();
        thread::spawn(move || read_output(reader, output, input));
        thread::spawn(move || {
            let code = child.wait().ok().map(|status| status.exit_code());
            let mut screen = lock(&screen);
            screen.exit = Some(code);
            screen.broadcast(&Event::Exit { code });
        });
        Ok(terminal)
    }

    pub fn exit(&self) -> Option<Option<u32>> {
        lock(&self.screen).exit
    }

    pub fn is_running(&self) -> bool {
        self.exit().is_none()
    }

    /// Re-evaluates the state. Returns it when it changed.
    pub fn tick(&self) -> Option<AgentState> {
        let mut screen = lock(&self.screen);
        screen
            .subscribers
            .retain(|s| s.try_send(Event::Ping).is_ok());
        let watched = !screen.subscribers.is_empty();
        let idle = screen.last_output.elapsed();
        let contents = match screen.agent {
            Some(_) => screen.parser.screen().contents(),
            None => String::new(),
        };
        // A process that has printed nothing yet is starting, not finished.
        let detected = detect(screen.agent, &contents, idle.min(ACTIVITY_WINDOW * 2));
        let exit = screen.exit;
        screen.tracker.update(detected, exit, watched)
    }

    pub fn state(&self) -> AgentState {
        lock(&self.screen).tracker.state()
    }

    pub fn hook(&self, state: AgentState) {
        lock(&self.screen).tracker.hook(state);
        self.tick();
    }

    pub fn send(&self, bytes: Vec<u8>) -> Result<()> {
        if !self.is_running() {
            return Err(Error::Conflict("the process of this tab has ended".into()));
        }
        self.input
            .try_send(bytes)
            .map_err(|_| Error::Conflict("the tab is not reading its input".into()))?;
        lock(&self.screen).tracker.input();
        Ok(())
    }

    pub fn resize(&self, size: Size) -> Result<()> {
        let size = size.clamped();
        lock(&self.master)
            .resize(pty_size(size))
            .map_err(pty_error)?;
        lock(&self.screen)
            .parser
            .screen_mut()
            .set_size(size.rows, size.cols);
        Ok(())
    }

    /// Plain text of the screen preceded by up to `lines` of history.
    pub fn read(&self, lines: usize) -> String {
        let mut guard = lock(&self.screen);
        let screen = guard.parser.screen_mut();
        let (rows, cols) = screen.size();
        screen.set_scrollback(usize::MAX);
        let mut offset = lines.min(screen.scrollback());
        let mut out: Vec<String> = Vec::new();
        while offset > 0 {
            screen.set_scrollback(offset);
            let take = offset.min(rows as usize);
            out.extend(screen.rows(0, cols).take(take));
            offset -= take;
        }
        screen.set_scrollback(0);
        out.extend(screen.rows(0, cols));
        while out.last().is_some_and(|line| line.trim().is_empty()) {
            out.pop();
        }
        out.join("\n")
    }

    /// Registers a viewer. The first event redraws the current screen, and no
    /// output is lost or repeated after it.
    pub fn subscribe(&self) -> Receiver<Event> {
        let (tx, rx) = sync_channel(SUBSCRIBER_QUEUE);
        let mut screen = lock(&self.screen);
        let (rows, cols) = screen.parser.screen().size();
        let _ = tx.try_send(Event::Snapshot {
            size: Size { rows, cols },
            data: encode(&screen.parser.screen().state_formatted()),
        });
        match screen.exit {
            Some(code) => {
                let _ = tx.try_send(Event::Exit { code });
            }
            None => screen.subscribers.push(tx),
        }
        screen.tracker.seen();
        rx
    }

    /// Hangs up every process of the terminal session and kills what stays.
    /// Shell jobs have their own process groups, so signalling the shell alone
    /// would leave them orphaned.
    pub fn kill(&self) {
        #[cfg(unix)]
        {
            let Some(leader) = self.pid.and_then(|p| i32::try_from(p).ok()) else {
                return;
            };
            // After the program ended, a live process with its id is a new one
            // that reused it, and so is its group.
            // SAFETY: signal 0 only asks whether the process exists.
            if !self.is_running() && unsafe { libc::kill(leader, 0) } == 0 {
                return;
            }
            session::signal(leader, libc::SIGHUP);
            let deadline = Instant::now() + Duration::from_millis(500);
            while !session::members(leader).is_empty() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            session::signal(leader, libc::SIGKILL);
        }
        if self.is_running() {
            let _ = lock(&self.killer).kill();
        }
        let deadline = Instant::now() + Duration::from_secs(1);
        while self.is_running() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn bracketed_paste(&self) -> bool {
        lock(&self.screen).parser.screen().bracketed_paste()
    }

    /// Something beyond the program of the tab itself is running.
    pub fn has_children(&self) -> bool {
        #[cfg(unix)]
        {
            let leader = self.pid.and_then(|p| i32::try_from(p).ok());
            leader.is_some_and(|l| session::members(l).iter().any(|&p| p != l))
        }
        #[cfg(not(unix))]
        {
            // Unknown, so assume it does.
            self.is_running()
        }
    }

    /// Time since the program printed or received something.
    pub fn idle(&self) -> Duration {
        lock(&self.screen).last_output.elapsed()
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }
}

/// The PTY child is a session leader, and the session id stays reserved while
/// any member lives, so matching on it cannot hit an unrelated process.
#[cfg(unix)]
mod session {
    pub fn signal(leader: i32, signal: i32) {
        let members = members(leader);
        // SAFETY: kill and killpg only take integers; a gone target is ESRCH.
        unsafe {
            if leader > 1 {
                libc::killpg(leader, signal);
            }
            for pid in members {
                libc::kill(pid, signal);
            }
        }
    }

    pub fn members(leader: i32) -> Vec<i32> {
        let own = std::process::id();
        all_pids()
            .into_iter()
            .filter(|&pid| pid > 1 && pid as u32 != own)
            // SAFETY: getsid only takes an integer.
            .filter(|&pid| unsafe { libc::getsid(pid) } == leader)
            .filter(|&pid| !is_zombie(pid))
            .collect()
    }

    #[cfg(target_os = "linux")]
    fn all_pids() -> Vec<i32> {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        entries
            .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
            .collect()
    }

    #[cfg(target_os = "linux")]
    fn is_zombie(pid: i32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|s| Some(s.rsplit_once(')')?.1.trim_start().starts_with('Z')))
            .unwrap_or(false)
    }

    #[cfg(target_os = "macos")]
    fn all_pids() -> Vec<i32> {
        let mut pids = vec![0i32; 8192];
        let bytes = i32::try_from(std::mem::size_of_val(pids.as_slice())).unwrap_or(i32::MAX);
        // SAFETY: the buffer is valid for `bytes` bytes.
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        pids.truncate(usize::try_from(count).unwrap_or(0));
        pids
    }

    // getsid fails on zombies here, so they are already filtered out.
    #[cfg(target_os = "macos")]
    fn is_zombie(_pid: i32) -> bool {
        false
    }

    // Other Unixes only get the process group signal above.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn all_pids() -> Vec<i32> {
        Vec::new()
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn is_zombie(_pid: i32) -> bool {
        false
    }
}

fn read_output(
    mut reader: Box<dyn Read + Send>,
    screen: Arc<Mutex<Screen>>,
    input: SyncSender<Vec<u8>>,
) {
    let mut chunk = [0u8; 8192];
    let mut limiter = OscLimiter::default();
    loop {
        let read = match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let output = limiter.filter(&chunk[..read]);
        let reply = {
            let mut screen = lock(&screen);
            screen.parser.process(&output);
            screen.last_output = Instant::now();
            if !screen.subscribers.is_empty() {
                let event = Event::Output {
                    data: encode(&output),
                };
                screen.broadcast(&event);
            }
            std::mem::take(&mut screen.parser.callbacks_mut().0)
        };
        if !reply.is_empty() {
            // Never block the reader on a child that is not reading.
            let _ = input.try_send(reply);
        }
    }
}

fn write_input(mut writer: Box<dyn Write + Send>, input: Receiver<Vec<u8>>) {
    for bytes in input {
        if writer
            .write_all(&bytes)
            .and_then(|()| writer.flush())
            .is_err()
        {
            break;
        }
    }
}

/// A poisoned lock only means a thread panicked; the data is still usable.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn pty_size(size: Size) -> PtySize {
    PtySize {
        rows: size.rows,
        cols: size.cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn pty_error(error: impl std::fmt::Display) -> Error {
    Error::Io(std::io::Error::other(error.to_string()))
}
