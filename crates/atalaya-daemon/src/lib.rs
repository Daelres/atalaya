//! The daemon owns terminals, worktrees and state. Interfaces are clients of
//! its local API, so closing them does not stop anything.

mod notify;
mod server;
mod service;
mod terminal;

pub use server::{Daemon, run};
