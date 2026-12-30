//! Accept loop, authentication and framing.

use std::fs::File;
use std::io::BufReader;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::thread;
use std::time::{Duration, Instant};

use atalaya_core::paths::{Paths, random_hex};
use atalaya_core::protocol::*;
use atalaya_core::transport::{self, Listener, Stream};
use atalaya_core::{Error, Result};

use crate::service::Service;

const MAX_CONNECTIONS: usize = 128;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const HEARTBEAT: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_millis(500);

pub struct Daemon {
    paths: Paths,
    secret: Vec<u8>,
    service: Arc<Service>,
    listener: Listener,
    stopping: Arc<AtomicBool>,
    connections: Arc<AtomicUsize>,
    /// Held for the lifetime of the daemon: only one per data directory.
    _lock: DaemonLock,
}

/// Unlocks explicitly on drop. A child forked at the same moment briefly holds
/// a copy of the descriptor, which would otherwise keep the lock taken.
struct DaemonLock(File);

impl DaemonLock {
    fn acquire(paths: &Paths) -> Result<Self> {
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(paths.lock_file())?;
        file.try_lock()
            .map_err(|_| Error::Conflict("a daemon is already running".into()))?;
        Ok(DaemonLock(file))
    }
}

impl Drop for DaemonLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl Daemon {
    pub fn new(paths: Paths) -> Result<Self> {
        paths.ensure()?;
        let lock = DaemonLock::acquire(&paths)?;
        let secret = paths.load_or_create_token()?;
        let service = Arc::new(Service::new(paths.clone())?);
        let listener = Listener::bind(&paths)?;
        Ok(Daemon {
            paths,
            secret,
            service,
            listener,
            stopping: Arc::default(),
            connections: Arc::default(),
            _lock: lock,
        })
    }

    /// Alerts through the desktop. The `atalayad` program turns this on.
    pub fn with_system_notifications(self) -> Self {
        self.service.use_system_notifications();
        self
    }

    /// Serves until a client asks for shutdown.
    pub fn serve(self) -> Result<()> {
        self.service.restore();
        let cleaner = (self.service.clone(), self.stopping.clone());
        thread::spawn(move || {
            let (service, stopping) = cleaner;
            let mut last = Instant::now();
            while !stopping.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_secs(60));
                if service.automatic_clean(last.elapsed()) {
                    last = Instant::now();
                }
            }
        });
        let monitor = (self.service.clone(), self.stopping.clone());
        thread::spawn(move || {
            let (service, stopping) = monitor;
            while !stopping.load(Ordering::SeqCst) {
                service.tick();
                thread::sleep(TICK);
            }
        });
        loop {
            let stream = match self.listener.accept() {
                Ok(stream) => stream,
                Err(e) => {
                    eprintln!("accept failed: {e}");
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
            };
            if self.stopping.load(Ordering::SeqCst) {
                break;
            }
            if self.connections.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                eprintln!("connection limit reached");
                continue;
            }
            self.connections.fetch_add(1, Ordering::SeqCst);
            let connection = Connection {
                paths: self.paths.clone(),
                secret: self.secret.clone(),
                service: self.service.clone(),
                stopping: self.stopping.clone(),
            };
            let connections = self.connections.clone();
            thread::spawn(move || {
                if let Err(e) = connection.serve(stream) {
                    eprintln!("connection closed: {}", e.code());
                }
                connections.fetch_sub(1, Ordering::SeqCst);
            });
        }
        self.service.close_all();
        let _ = std::fs::remove_file(self.paths.socket());
        Ok(())
    }

    fn service(&self) -> Arc<Service> {
        self.service.clone()
    }
}

struct Connection {
    paths: Paths,
    secret: Vec<u8>,
    service: Arc<Service>,
    stopping: Arc<AtomicBool>,
}

impl Connection {
    fn serve(&self, stream: Stream) -> Result<()> {
        transport::set_timeout(&stream, Some(HANDSHAKE_TIMEOUT));
        let mut reader = BufReader::new(stream);
        self.authenticate(&mut reader)?;
        // Authenticated clients may stay idle for as long as they like.
        transport::set_timeout(reader.get_ref(), None);

        while let Some(frame) = read_frame(&mut reader, MAX_REQUEST)? {
            let value: serde_json::Value = serde_json::from_slice(&frame)?;
            let id = value.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
            let request = match serde_json::from_value::<Envelope>(value) {
                Ok(envelope) => envelope.request,
                Err(_) => {
                    let error = ErrorBody {
                        code: "unsupported".into(),
                        message: "unknown method or invalid parameters".into(),
                    };
                    respond(&mut reader, id, Err(error))?;
                    continue;
                }
            };
            match request {
                Request::TabAttach { tab } => return self.stream_tab(&mut reader, id, tab),
                Request::Shutdown => {
                    respond(&mut reader, id, Ok(serde_json::Value::Null))?;
                    self.stopping.store(true, Ordering::SeqCst);
                    // Wake the accept loop so that it notices.
                    drop(transport::connect(&self.paths));
                    return Ok(());
                }
                request => {
                    let result = self
                        .service
                        .handle(request)
                        .map_err(|e| ErrorBody::from(&e));
                    respond(&mut reader, id, result)?;
                }
            }
        }
        Ok(())
    }

    fn authenticate(&self, reader: &mut BufReader<Stream>) -> Result<()> {
        let hello: ClientHello = read_message(reader, MAX_HANDSHAKE)?;
        if hello.nonce.len() < 32 {
            return Err(Error::Auth("weak nonce".into()));
        }
        let proto = match negotiate(hello.proto_min, hello.proto_max) {
            Ok(proto) => proto,
            Err(e) => {
                write_message(reader.get_mut(), &ErrorBody::from(&e))?;
                return Err(e);
            }
        };
        let nonce = random_hex(32)?;
        write_message(
            reader.get_mut(),
            &ServerHello {
                proto,
                mac: proof(&self.secret, Role::Server, proto, &hello.nonce, &nonce),
                nonce: nonce.clone(),
            },
        )?;
        let auth: ClientAuth = read_message(reader, MAX_HANDSHAKE)?;
        verify(
            &self.secret,
            Role::Client,
            proto,
            &hello.nonce,
            &nonce,
            &auth.mac,
        )?;
        write_message(reader.get_mut(), &Ready { ready: true })
    }

    fn stream_tab(&self, reader: &mut BufReader<Stream>, id: u64, tab: i64) -> Result<()> {
        let events = match self.service.subscribe(tab) {
            Ok(events) => events,
            Err(e) => return respond(reader, id, Err(ErrorBody::from(&e))),
        };
        respond(reader, id, Ok(serde_json::Value::Null))?;
        transport::set_timeout(reader.get_ref(), Some(HANDSHAKE_TIMEOUT));
        loop {
            let event = match events.recv_timeout(HEARTBEAT) {
                Ok(event) => event,
                // The heartbeat is how a gone viewer is noticed.
                Err(RecvTimeoutError::Timeout) => Event::Ping,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            };
            write_message(reader.get_mut(), &event)?;
        }
    }
}

fn respond(
    reader: &mut BufReader<Stream>,
    id: u64,
    result: std::result::Result<serde_json::Value, ErrorBody>,
) -> Result<()> {
    let response = match result {
        Ok(value) => Response {
            id,
            result: Some(value),
            error: None,
        },
        Err(error) => Response {
            id,
            result: None,
            error: Some(error),
        },
    };
    write_message(reader.get_mut(), &response)
}

/// Entry point of the `atalayad` binary.
pub fn run(paths: Paths) -> Result<()> {
    let daemon = Daemon::new(paths)?.with_system_notifications();
    let service = daemon.service();
    ctrlc::set_handler(move || {
        service.close_all();
        std::process::exit(0);
    })
    .map_err(|e| Error::invalid(format!("cannot install signal handler: {e}")))?;
    daemon.serve()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_the_lock_frees_it_even_with_an_inherited_descriptor() {
        let root = std::env::temp_dir().join(format!("atalaya-lock-{}", random_hex(8).unwrap()));
        let paths = Paths::under(root.clone());
        paths.ensure().unwrap();
        let lock = DaemonLock::acquire(&paths).unwrap();
        // What a fork leaves behind until it execs.
        let inherited = lock.0.try_clone().unwrap();
        assert!(DaemonLock::acquire(&paths).is_err());
        drop(lock);
        assert!(DaemonLock::acquire(&paths).is_ok());
        drop(inherited);
        std::fs::remove_dir_all(root).unwrap();
    }
}
