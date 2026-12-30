//! The daemon. Clients start it on demand from their own directory.

use atalaya_core::paths::Paths;

fn main() -> std::process::ExitCode {
    match Paths::from_env().and_then(atalaya_daemon::run) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("atalayad: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}
