//! Terminal interface. A client of the daemon: quitting leaves every terminal
//! running.

pub mod app;
pub mod keys;
mod runtime;
pub mod ui;

pub use runtime::run;
