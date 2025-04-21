// src/lib.rs

pub mod db_module;
pub use db_module::{ execute, execute_non_query, shutdown as shutdown_db, SqlValue, DbError };

pub mod log_module;
pub use log_module::{ console_print, set_log_level, shutdown_logger };

pub mod config_module;
pub use config_module::Config;

pub mod push_module;
pub use push_module::{ push, shutdown_push_worker };


// Allow consumers (and our macro) to refer to `Lazy` via `$crate::Lazy`
pub use once_cell::sync::Lazy;

/// A guard that initializes all subsystems on creation,
/// and shuts them down when dropped.
pub struct AppGuard;

impl AppGuard {
    /// Bring up DB → Logging → Push in that order.
    pub fn init() -> Self {
        // 1. DB (creates the file, spawns the thread)
        db_module::initialize();

        // 2. Logging (creates the logs table, starts its worker)
        log_module::initialize();

        // 3. Push (creates the push table, starts its worker)
        push_module::initialize();

        AppGuard
    }
}

impl Drop for AppGuard {
    fn drop(&mut self) {
        // Shutdown in reverse order
        shutdown_logger();         // flush & stop logging
        shutdown_push_worker();    // stop push worker
        shutdown_db();             // stop DB thread
    }
}
