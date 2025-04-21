// src/log_module.rs

use chrono::{Local, Datelike, Timelike, Duration as ChronoDuration};
use colored::*;
use once_cell::sync::Lazy;
use std::{
    process::exit, sync::{
        mpsc::{self, Receiver, Sender}, Mutex, RwLock
    }, thread::{self, JoinHandle}, time::Duration as StdDuration
};
use ctor::ctor;
use libc;

use crate::{
    execute_non_query,
    SqlValue,
    config_module::Config,
};

/// Log levels for comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Debug   = 10,
    Info    = 20,
    Warning = 30,
    Error   = 40,
}

impl LogLevel {
    pub fn from_str(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "debug"   => LogLevel::Debug,
            "info"    => LogLevel::Info,
            "warning" => LogLevel::Warning,
            "error"   => LogLevel::Error,
            _         => LogLevel::Debug,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::Debug   => "debug",
            LogLevel::Info    => "info",
            LogLevel::Warning => "warning",
            LogLevel::Error   => "error",
        }
    }
}

/// Global log level (default = Debug)
static CURRENT_LOG_LEVEL: Lazy<RwLock<LogLevel>> =
    Lazy::new(|| RwLock::new(LogLevel::Debug));

/// Change the log level at runtime.
pub fn set_log_level(level: &str) {
    // force lowercase compare
    match level.to_lowercase().as_str() {
        "debug"   => *CURRENT_LOG_LEVEL.write().unwrap() = LogLevel::Debug,
        "info"    => *CURRENT_LOG_LEVEL.write().unwrap() = LogLevel::Info,
        "warning" => *CURRENT_LOG_LEVEL.write().unwrap() = LogLevel::Warning,
        "error"   => *CURRENT_LOG_LEVEL.write().unwrap() = LogLevel::Error,
        other     => {
            // fatal if config gave us something unrecognized
            eprintln!(
                "{}",
                format!("Fatal: invalid log_level '{}' in config.yaml; must be one of debug|info|warning|error", other)
                    .red()
            );
            exit(1);
        }
    }
}

fn current_log_level() -> LogLevel {
    *CURRENT_LOG_LEVEL.read().unwrap()
}

/// Internal queue messages.
enum Message {
    Record { ts: String, level: String, msg: String },
    Shutdown,
}

/// Logger handle: sender + worker handle.
struct Logger {
    tx: Sender<Message>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

/// Lazily initialize: load config, create table, spawn threads.
static LOGGER: Lazy<Logger> = Lazy::new(|| {
    // Force config load (exit on failure)
    let _ = Config::get();

    // Create logs table WITHOUT a calling_function column
    let _ = execute_non_query(
        r#"
        CREATE TABLE IF NOT EXISTS logs (
            timestamp TEXT    NOT NULL,
            level     TEXT    NOT NULL,
            message   TEXT    NOT NULL
        )
        "#,
        vec![],
    );

    // Channel + DB writer thread
    let (tx, rx) = mpsc::channel();
    let handle = thread::spawn(move || log_worker(rx));

    // Detached daily-cleanup scheduler
    thread::spawn(cleanup_scheduler);

    Logger { tx, handle: Mutex::new(Some(handle)) }
});

/// Worker thread: write queued records into SQLite.
fn log_worker(rx: Receiver<Message>) {
    while let Ok(msg) = rx.recv() {
        match msg {
            Message::Record { ts, level, msg } => {
                let _ = execute_non_query(
                    "INSERT INTO logs (timestamp, level, message) VALUES (?1,?2,?3)",
                    vec![
                        SqlValue::Text(ts),
                        SqlValue::Text(level),
                        SqlValue::Text(msg),
                    ],
                );
            }
            Message::Shutdown => break,
        }
    }
}

/// Cleanup thread: run cleanup just after midnight every day.
fn cleanup_scheduler() {
    loop {
        let now = Local::now();
        let next_mid = (now.date_naive() + ChronoDuration::days(1))
            .and_hms_opt(0, 0, 0)
            .expect("Failed to compute next midnight");
        let wait = (next_mid - now.naive_local()).num_seconds() as u64 + 1;
        thread::sleep(StdDuration::from_secs(wait));
        clean_logs();
    }
}

fn clean_logs() {
    let today_mid = Local::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .expect("Failed to compute today’s midnight");
    let cutoff = today_mid - ChronoDuration::days(14);
    let cutoff_str = cutoff.format("%Y-%m-%d %H:%M:%S%.3f").to_string();

    let _ = execute_non_query(
        "DELETE FROM logs WHERE timestamp < ?1",
        vec![SqlValue::Text(cutoff_str.clone())],
    );
    console_print(
        &format!("Deleted logs before {}", cutoff_str),
        "info",
    );

    let _ = execute_non_query("VACUUM;", vec![]);
    console_print("Database vacuum complete", "info");
}

/// Enqueue a log record.
fn enqueue(ts: String, level: String, msg: String) {
    let _ = LOGGER.tx.send(Message::Record { ts, level, msg });
}

/// Public API: print to console and enqueue for DB logging.
pub fn console_print(message: &str, level: &str) {
    let lvl = LogLevel::from_str(level);
    if lvl < current_log_level() {
        return;
    }

    // Timestamp "YYYY-MM-DD hh:mm:ss.mmm"
    let now = Local::now();
    let ts = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        now.year(), now.month(), now.day(),
        now.hour(), now.minute(), now.second(),
        now.timestamp_subsec_millis(),
    );

    // Console output
    let colored = match lvl {
        LogLevel::Error   => message.red(),
        LogLevel::Warning => message.yellow(),
        LogLevel::Debug   => message.cyan(),
        LogLevel::Info    => message.normal(),
    };
    println!("{} [{}] {}", ts.blue().bold(), lvl.as_str(), colored);

    // Enqueue for DB
    enqueue(ts, lvl.as_str().into(), message.to_string());
}

/// Public API: flush and join the logger on exit.
pub fn shutdown_logger() {
    let _ = LOGGER.tx.send(Message::Shutdown);
    if let Some(h) = LOGGER.handle.lock().unwrap().take() {
        let _ = h.join();
    }
    // we've torn down the DB thread, so just print directly
    if LogLevel::Debug >= current_log_level() {
        let now = Local::now();
        let ts = format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            now.year(), now.month(), now.day(),
            now.hour(), now.minute(), now.second(),
            now.timestamp_subsec_millis()
        );
        println!("{} [{}] {}", ts.blue().bold(), "debug", "Logger shutdown complete");
    }
}

// Automatically call shutdown_logger() at normal process exit.
extern "C" fn exit_handler() {
    shutdown_logger();
}
#[ctor]
fn register_exit_handler() {
    unsafe { libc::atexit(exit_handler) };
}

/// Force the logger to start (create table, spawn worker, scheduler)
pub fn initialize() {
    Lazy::force(&LOGGER);
    console_print("Logger worker initialized",  "debug");
}