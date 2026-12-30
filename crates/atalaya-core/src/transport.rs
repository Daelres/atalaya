//! The only platform specific part of the API: a Unix domain socket inside a
//! `0700` directory, or a Windows named pipe restricted to its owner.

use std::time::Duration;

use crate::Result;
use crate::paths::Paths;

pub use imp::{Listener, Stream};

#[cfg(unix)]
mod imp {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};

    use super::*;

    pub type Stream = UnixStream;
    pub struct Listener(UnixListener);

    impl Listener {
        /// The caller must hold the daemon lock: a leftover socket is removed.
        pub fn bind(paths: &Paths) -> Result<Self> {
            paths.ensure()?;
            let socket = paths.socket();
            match std::fs::remove_file(&socket) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            let listener = UnixListener::bind(&socket)?;
            std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
            Ok(Listener(listener))
        }

        pub fn accept(&self) -> Result<Stream> {
            Ok(self.0.accept()?.0)
        }
    }

    pub fn connect(paths: &Paths) -> Result<Stream> {
        Ok(UnixStream::connect(paths.socket())?)
    }

    pub fn set_timeout(stream: &Stream, timeout: Option<Duration>) {
        let _ = stream.set_read_timeout(timeout);
        let _ = stream.set_write_timeout(timeout);
    }
}

#[cfg(windows)]
mod imp {
    use interprocess::local_socket::prelude::*;
    use interprocess::local_socket::{GenericNamespaced, ListenerOptions};
    use interprocess::os::windows::local_socket::ListenerOptionsExt;
    use interprocess::os::windows::security_descriptor::SecurityDescriptor;
    use sha2::{Digest, Sha256};
    use widestring::u16cstr;

    use super::*;

    pub type Stream = interprocess::local_socket::Stream;
    pub struct Listener(interprocess::local_socket::Listener);

    fn pipe_name(paths: &Paths) -> String {
        let digest = Sha256::digest(paths.data_dir.to_string_lossy().as_bytes());
        format!("atalaya-{}", crate::paths::hex(&digest[..12]))
    }

    impl Listener {
        pub fn bind(paths: &Paths) -> Result<Self> {
            paths.ensure()?;
            // Protected DACL: full access for the owner, nothing for others.
            let descriptor = SecurityDescriptor::deserialize(u16cstr!("D:P(A;;GA;;;OW)"))?;
            let name = pipe_name(paths).to_ns_name::<GenericNamespaced>()?;
            let listener = ListenerOptions::new()
                .name(name)
                .security_descriptor(descriptor)
                .create_sync()?;
            Ok(Listener(listener))
        }

        pub fn accept(&self) -> Result<Stream> {
            Ok(self.0.accept()?)
        }
    }

    pub fn connect(paths: &Paths) -> Result<Stream> {
        let name = pipe_name(paths).to_ns_name::<GenericNamespaced>()?;
        Ok(Stream::connect(name)?)
    }

    pub fn set_timeout(stream: &Stream, timeout: Option<Duration>) {
        // Named pipes may not support timeouts; the connection cap still holds.
        let _ = stream.set_recv_timeout(timeout);
        let _ = stream.set_send_timeout(timeout);
    }
}

pub fn connect(paths: &Paths) -> Result<Stream> {
    imp::connect(paths)
}

pub fn set_timeout(stream: &Stream, timeout: Option<Duration>) {
    imp::set_timeout(stream, timeout)
}
