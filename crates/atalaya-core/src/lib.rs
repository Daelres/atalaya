//! Core of Atalaya. It has no UI dependencies: the daemon, the CLI, the TUI
//! and the GUI are all built on top of this crate.

pub mod agents;
pub mod ansi;
pub mod cleanup;
pub mod client;
pub mod config;
pub mod diff;
pub mod error;
pub mod exec;
pub mod git;
pub mod github;
pub mod include;
pub mod model;
pub mod names;
pub mod paths;
pub mod prompt;
pub mod protocol;
pub mod state;
pub mod status;
pub mod transport;

pub use error::{Error, Result};
pub use names::directory_name;
