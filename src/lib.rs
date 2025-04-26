// src/lib.rs

pub mod db_module;
pub use db_module::{ execute, execute_non_query, shutdown as shutdown_db, SqlValue, DbError };

pub mod log_module;
pub use log_module::{ console_print, set_log_level, shutdown_logger };

pub mod config_module;
pub use config_module::Config;

pub mod push_module;
pub use push_module::{ push, shutdown_push_worker };

// Export once_cell’s Lazy
pub use once_cell::sync::Lazy;

// only on Unix we bring in the Signals iterator
#[cfg(unix)]
mod os_signals {
    use super::{shutdown_db, shutdown_logger, shutdown_push_worker};
    use signal_hook::consts::signal::{SIGINT, SIGTERM};
    use signal_hook::iterator::Signals;
    use std::thread;
    // bring in libc for _exit()
    use libc;

    pub fn register_signal_handlers() {
        let mut signals = Signals::new(&[SIGINT, SIGTERM])
            .expect("Failed to register unix signal handlers");
        thread::spawn(move || {
            for sig in signals.forever() {
                eprintln!("Received signal {:?}, shutting down…", sig);
                // flush & stop subsystems
                shutdown_logger();
                shutdown_push_worker();
                shutdown_db();
                // immediately exit (no atexit, no TLS panics)
                unsafe { libc::_exit(0) };
            }
        });
    }
}

// on Windows (and as a universal fallback) use the ctrlc crate
#[cfg(windows)]
mod os_signals {
    use super::{shutdown_db, shutdown_logger, shutdown_push_worker};
    pub fn register_signal_handlers() {
        ctrlc::set_handler(move || {
            eprintln!("Received Ctrl‑C or termination event, shutting down…");
            shutdown_logger();
            shutdown_push_worker();
            shutdown_db();
            std::process::exit(0);
        })
        .expect("Error setting Ctrl-C handler");
    }
}

// re‑export the one correct for this platform
use os_signals::register_signal_handlers;

pub struct AppGuard;

impl AppGuard {
    pub fn init() -> Self {
        // bring up DB → Logging → Push
        db_module::initialize();
        log_module::initialize();
        push_module::initialize();

        // now install our platform‐specific hooks
        register_signal_handlers();

        AppGuard
    }
}

impl Drop for AppGuard {
    fn drop(&mut self) {
        shutdown_logger();
        shutdown_push_worker();
        shutdown_db();
    }
}