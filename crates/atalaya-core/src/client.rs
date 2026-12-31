//! Blocking client of the daemon API, shared by the CLI, the TUI and the GUI.

use std::io::{BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;

use crate::paths::{Paths, random_hex};
use crate::protocol::*;
use crate::transport::{self, Stream};
use crate::{Error, Result};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const CALL_TIMEOUT: Duration = Duration::from_secs(120);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Client {
    reader: BufReader<Stream>,
    next_id: u64,
}

impl Client {
    pub fn connect(paths: &Paths) -> Result<Self> {
        let stream = transport::connect(paths)?;
        Self::handshake(stream, &paths.load_token()?)
    }

    /// `None` only when nothing is listening. Every other failure, including a
    /// rejected handshake, is an error: a daemon may well be running.
    pub fn connect_if_running(paths: &Paths) -> Result<Option<Self>> {
        use std::io::ErrorKind::{ConnectionRefused, NotFound};

        let stream = match transport::connect(paths) {
            Ok(stream) => stream,
            Err(Error::Io(e)) if matches!(e.kind(), NotFound | ConnectionRefused) => {
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        Ok(Some(Self::handshake(stream, &paths.load_token()?)?))
    }

    /// Stops the daemon and returns once it has released its lock, so that no
    /// later command can reach it while it is still closing its tabs.
    pub fn shutdown(mut self, paths: &Paths) -> Result<()> {
        self.call::<()>(Request::Shutdown)?;
        let lock = std::fs::File::options()
            .write(true)
            .open(paths.lock_file())?;
        let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
        while lock.try_lock().is_err() {
            if Instant::now() > deadline {
                return Err(Error::Conflict("the daemon is still shutting down".into()));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        lock.unlock()?;
        Ok(())
    }

    /// Connects, starting the daemon next to the current executable if needed.
    pub fn connect_or_start(paths: &Paths) -> Result<Self> {
        match Self::connect(paths) {
            Ok(client) => return Ok(client),
            Err(Error::Io(_) | Error::Auth(_)) => {}
            Err(e) => return Err(e),
        }
        start_daemon(paths)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match Self::connect(paths) {
                Ok(client) => return Ok(client),
                Err(e) if Instant::now() > deadline => return Err(e),
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    pub fn handshake(stream: Stream, secret: &[u8]) -> Result<Self> {
        transport::set_timeout(&stream, Some(HANDSHAKE_TIMEOUT));
        let mut reader = BufReader::new(stream);
        let nonce = random_hex(32)?;
        send(
            &mut reader,
            &ClientHello {
                proto_min: PROTO_MIN,
                proto_max: PROTO_MAX,
                nonce: nonce.clone(),
            },
        )?;
        let frame = read_frame(&mut reader, MAX_HANDSHAKE)?
            .ok_or_else(|| Error::Auth("the daemon closed the connection".into()))?;
        let hello: ServerHello = match serde_json::from_slice(&frame) {
            Ok(hello) => hello,
            Err(e) => {
                let body: ErrorBody = serde_json::from_slice(&frame).map_err(|_| e)?;
                return Err(Error::Remote {
                    code: body.code,
                    message: body.message,
                });
            }
        };
        verify(
            secret,
            Role::Server,
            hello.proto,
            &nonce,
            &hello.nonce,
            &hello.mac,
        )?;
        send(
            &mut reader,
            &ClientAuth {
                mac: proof(secret, Role::Client, hello.proto, &nonce, &hello.nonce),
            },
        )?;
        let ready: Ready = read_message(&mut reader, MAX_HANDSHAKE)
            .map_err(|_| Error::Auth("the daemon rejected the client".into()))?;
        if !ready.ready {
            return Err(Error::Auth("the daemon rejected the client".into()));
        }
        transport::set_timeout(reader.get_ref(), Some(CALL_TIMEOUT));
        Ok(Client { reader, next_id: 0 })
    }

    pub fn call<T: DeserializeOwned>(&mut self, request: Request) -> Result<T> {
        self.next_id += 1;
        let id = self.next_id;
        send(&mut self.reader, &Envelope { id, request })?;
        let response: Response = read_message(&mut self.reader, MAX_RESPONSE)?;
        if let Some(error) = response.error {
            return Err(Error::Remote {
                code: error.code,
                message: error.message,
            });
        }
        if response.id != id {
            return Err(Error::Protocol("response out of order".into()));
        }
        Ok(serde_json::from_value(
            response.result.unwrap_or(serde_json::Value::Null),
        )?)
    }

    /// Consumes the connection and yields the output of a tab.
    pub fn attach(mut self, tab: i64) -> Result<Events> {
        self.call::<()>(Request::TabAttach { tab })?;
        transport::set_timeout(self.reader.get_ref(), None);
        Ok(Events {
            reader: self.reader,
        })
    }
}

pub struct Events {
    reader: BufReader<Stream>,
}

impl Iterator for Events {
    type Item = Result<Event>;

    fn next(&mut self) -> Option<Self::Item> {
        match read_frame(&mut self.reader, MAX_RESPONSE) {
            Ok(None) => None,
            Ok(Some(frame)) => Some(serde_json::from_slice(&frame).map_err(Error::from)),
            Err(e) => Some(Err(e)),
        }
    }
}

fn send(reader: &mut BufReader<Stream>, message: &impl serde::Serialize) -> Result<()> {
    write_message(reader.get_mut(), message)?;
    reader.get_mut().flush()?;
    Ok(())
}

/// Path of `atalayad`: only the sibling of the running program, never `PATH`.
fn daemon_program() -> Result<std::path::PathBuf> {
    let current = std::env::current_exe()?.canonicalize()?;
    let name = if cfg!(windows) {
        "atalayad.exe"
    } else {
        "atalayad"
    };
    let program = current.with_file_name(name);
    if program.is_file() {
        Ok(program)
    } else {
        Err(Error::NotFound(format!(
            "daemon not found at {}",
            program.display()
        )))
    }
}

pub fn start_daemon(paths: &Paths) -> Result<()> {
    paths.ensure()?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.log_file())?;
    let mut command = Command::new(daemon_program()?);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    #[cfg(unix)]
    {
        // Its own process group: closing the terminal must not stop it.
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x8;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    command.spawn()?;
    Ok(())
}
