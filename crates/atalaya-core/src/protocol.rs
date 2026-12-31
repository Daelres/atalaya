//! Local API: newline delimited JSON over a user only socket or named pipe.
//!
//! The handshake is a mutual HMAC challenge: the secret never travels, a
//! client learns that the server knows it, and the other way round.
//!
//! ```text
//! client -> {"proto_min":1,"proto_max":1,"nonce":..}
//! server -> {"proto":1,"nonce":..,"mac":..}
//! client -> {"mac":..}
//! server -> {"ready":true}
//! client -> {"id":1,"method":"space_list"}
//! server -> {"id":1,"result":[..]}
//! ```
//!
//! Within a protocol version changes are additive only: peers ignore unknown
//! fields, and unknown methods return the `unsupported` error code.

use std::io::{BufRead, Read, Write};
use std::path::PathBuf;

use base64::Engine as _;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::model::{AgentKind, AgentState};
use crate::{Error, Result};

pub const PROTO_MIN: u32 = 1;
pub const PROTO_MAX: u32 = 1;
/// Largest message a server accepts.
pub const MAX_REQUEST: usize = 1024 * 1024;
/// Largest message a client accepts (screen snapshots and long reads).
pub const MAX_RESPONSE: usize = 16 * 1024 * 1024;
/// Largest handshake message, read before the peer is trusted.
pub const MAX_HANDSHAKE: usize = 512;

#[derive(Debug, Serialize, Deserialize)]
pub struct ClientHello {
    pub proto_min: u32,
    pub proto_max: u32,
    pub nonce: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ServerHello {
    pub proto: u32,
    pub nonce: String,
    pub mac: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ClientAuth {
    pub mac: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Ready {
    pub ready: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
}

impl From<&Error> for ErrorBody {
    fn from(error: &Error) -> Self {
        ErrorBody {
            code: error.code().to_string(),
            message: error.to_string(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorBody>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Size {
    pub rows: u16,
    pub cols: u16,
}

impl Size {
    /// Bounds the memory a single terminal can take.
    pub fn clamped(self) -> Size {
        Size {
            rows: self.rows.clamp(2, 200),
            cols: self.cols.clamp(10, 500),
        }
    }
}

impl Default for Size {
    fn default() -> Self {
        Size {
            rows: 30,
            cols: 100,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Request {
    Ping,
    RepoAdd {
        path: PathBuf,
        #[serde(default)]
        name: Option<String>,
    },
    RepoList,
    RepoRemove {
        name: String,
    },
    /// The setup command of a repository, if it declares one.
    RepoSetup {
        name: String,
    },
    /// Trusts the setup command identified by `hash`.
    RepoTrust {
        name: String,
        hash: String,
    },
    /// Pull request of the branch of a space.
    SpacePr {
        space: String,
    },
    /// Changes of a space since it left its base.
    SpaceDiff {
        space: String,
    },
    /// Types a prompt into the agent of a tab and sends it.
    TabPrompt {
        tab: i64,
        text: String,
    },
    /// Types a review comment into the agent of a tab and sends it.
    TabComment {
        tab: i64,
        file: String,
        line: u32,
        comment: String,
    },
    /// Removes spaces whose pull request was merged.
    SpaceClean {
        #[serde(default)]
        dry_run: bool,
    },
    SpaceCreate {
        repo: String,
        branch: String,
        #[serde(default)]
        base: Option<String>,
    },
    SpaceList,
    SpaceRemove {
        space: String,
        /// Close running tabs first. Uncommitted changes are never discarded.
        #[serde(default)]
        close_tabs: bool,
    },
    TabNew {
        space: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        agent: Option<AgentKind>,
        /// Overrides the agent or shell command.
        #[serde(default)]
        command: Option<Vec<String>>,
        #[serde(default)]
        size: Option<Size>,
    },
    TabList,
    TabRename {
        tab: i64,
        name: String,
    },
    /// Plain text of the screen plus `lines` of history.
    TabRead {
        tab: i64,
        #[serde(default)]
        lines: Option<usize>,
    },
    TabSend {
        tab: i64,
        /// Base64 of the bytes to type.
        data: String,
    },
    TabResize {
        tab: i64,
        size: Size,
    },
    /// State reported by an agent hook.
    AgentHook {
        tab: i64,
        state: AgentState,
    },
    /// Starts a stopped tab again.
    TabStart {
        tab: i64,
    },
    TabClose {
        tab: i64,
    },
    /// Turns the connection into a stream of [`Event`]s.
    TabAttach {
        tab: i64,
    },
    Shutdown,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Envelope {
    pub id: u64,
    #[serde(flatten)]
    pub request: Request,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// First event: redraws the current screen.
    Snapshot {
        size: Size,
        data: String,
    },
    Output {
        data: String,
    },
    Exit {
        code: Option<u32>,
    },
    Ping,
}

pub fn encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn decode(text: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|e| Error::Protocol(format!("invalid base64: {e}")))
}

/// Reads one line of at most `max` bytes. `None` means the peer closed.
pub fn read_frame(reader: &mut impl BufRead, max: usize) -> Result<Option<Vec<u8>>> {
    let mut frame = Vec::new();
    reader
        .by_ref()
        .take(max as u64 + 1)
        .read_until(b'\n', &mut frame)?;
    if frame.is_empty() {
        return Ok(None);
    }
    if frame.last() != Some(&b'\n') {
        return Err(Error::Protocol(if frame.len() > max {
            format!("message larger than {max} bytes")
        } else {
            "connection closed in the middle of a message".into()
        }));
    }
    frame.pop();
    Ok(Some(frame))
}

pub fn read_message<T: serde::de::DeserializeOwned>(
    reader: &mut impl BufRead,
    max: usize,
) -> Result<T> {
    let frame = read_frame(reader, max)?
        .ok_or_else(|| Error::Protocol("connection closed by the peer".into()))?;
    Ok(serde_json::from_slice(&frame)?)
}

pub fn write_message(writer: &mut impl Write, message: &impl Serialize) -> Result<()> {
    let mut frame = serde_json::to_vec(message)?;
    frame.push(b'\n');
    writer.write_all(&frame)?;
    writer.flush()?;
    Ok(())
}

#[derive(Clone, Copy)]
pub enum Role {
    Server,
    Client,
}

fn mac(secret: &[u8], role: Role, proto: u32, client: &str, server: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC takes any key length");
    let role: &[u8] = match role {
        Role::Server => b"atalaya-server",
        Role::Client => b"atalaya-client",
    };
    for part in [
        role,
        &proto.to_be_bytes(),
        client.as_bytes(),
        server.as_bytes(),
    ] {
        mac.update(&(part.len() as u64).to_be_bytes());
        mac.update(part);
    }
    mac
}

pub fn proof(secret: &[u8], role: Role, proto: u32, client: &str, server: &str) -> String {
    crate::paths::hex(
        &mac(secret, role, proto, client, server)
            .finalize()
            .into_bytes(),
    )
}

/// Constant time check of a proof sent by the peer.
pub fn verify(
    secret: &[u8],
    role: Role,
    proto: u32,
    client: &str,
    server: &str,
    received: &str,
) -> Result<()> {
    let bytes = unhex(received).ok_or_else(|| Error::Auth("malformed proof".into()))?;
    mac(secret, role, proto, client, server)
        .verify_slice(&bytes)
        .map_err(|_| Error::Auth("wrong secret".into()))
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

/// Highest version both sides speak.
pub fn negotiate(client_min: u32, client_max: u32) -> Result<u32> {
    let version = client_max.min(PROTO_MAX);
    if version >= client_min.max(PROTO_MIN) {
        Ok(version)
    } else {
        Err(Error::Remote {
            code: "unsupported_version".into(),
            message: format!(
                "daemon speaks protocol {PROTO_MIN}..={PROTO_MAX}, client {client_min}..={client_max}; update the older one"
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_negotiation() {
        assert_eq!(negotiate(1, 1).unwrap(), 1);
        assert_eq!(negotiate(1, 9).unwrap(), PROTO_MAX);
        assert_eq!(negotiate(2, 3).unwrap_err().code(), "unsupported_version");
    }

    #[test]
    fn unknown_fields_are_ignored_and_frames_are_bounded() {
        let envelope: Envelope = serde_json::from_str(
            r#"{"id":1,"method":"space_create","params":{"repo":"r","branch":"b","later":true},"x":1}"#,
        )
        .unwrap();
        assert!(matches!(envelope.request, Request::SpaceCreate { .. }));
        let ping: Envelope = serde_json::from_str(r#"{"id":2,"method":"ping"}"#).unwrap();
        assert_eq!(ping.request, Request::Ping);

        let mut long = std::io::Cursor::new(vec![b'a'; 100]);
        assert!(read_frame(&mut long, 10).is_err());
        let mut ok = std::io::Cursor::new(b"abc\n".to_vec());
        assert_eq!(read_frame(&mut ok, 3).unwrap().unwrap(), b"abc");
        assert_eq!(read_frame(&mut ok, 3).unwrap(), None);
    }

    #[test]
    fn proofs_are_bound_to_role_and_nonces() {
        let p = proof(b"k", Role::Server, 1, "a", "b");
        assert!(verify(b"k", Role::Server, 1, "a", "b", &p).is_ok());
        assert!(verify(b"k", Role::Client, 1, "a", "b", &p).is_err());
        assert!(verify(b"k", Role::Server, 1, "a", "c", &p).is_err());
        assert!(verify(b"other", Role::Server, 1, "a", "b", &p).is_err());
        assert!(verify(b"k", Role::Server, 1, "a", "b", "zz").is_err());
    }
}
