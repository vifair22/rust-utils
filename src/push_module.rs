use once_cell::sync::Lazy;
use reqwest::blocking::Client;
use reqwest::Error as ReqwestError;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use chrono::Utc;
use serde_yaml::Value;

use crate::{
    execute,
    execute_non_query,
    console_print,
    config_module::Config,
    SqlValue,
};

/// Maximum allowed characters per Pushover message.
const MAX_CHARS: usize   = 1024;
/// Maximum retry attempts.
const MAX_RETRIES: usize = 3;
/// Base delay seconds for exponential backoff.
const BASE_DELAY_SECS: u64 = 1;

/// Data needed to send one notification.
struct PushData {
    rowid:     i64,
    timestamp: i64,
    token:     String,
    user:      String,
    ttl:       i64,
    message:   String,
    title:     String,
}

/// Commands for the worker thread.
enum Message {
    Shutdown,
}

/// Manages the background push‑worker.
struct PushWorker {
    tx:     Sender<Message>,
    stop:   Arc<AtomicBool>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl PushWorker {
    /// Create the DB table if needed and spawn the worker thread.
    fn init() -> Self {
        // Load and validate Pushover config
        let cfg = Config::get();
        let po = cfg
            .get_subsection("Pushover", "notifications")
            .expect("Missing 'Pushover->notifications' subsection in config");

        // Validate and extract token/user as strings
        let _token = po.get("token")
            .and_then(Value::as_str)
            .expect("Missing or non‑string `token` in Pushover->notifications");
        let _user  = po.get("user")
            .and_then(Value::as_str)
            .expect("Missing or non‑string `user` in Pushover->notifications");

        // Ensure table
        let _ = execute_non_query(
            r#"
            CREATE TABLE IF NOT EXISTS push (
                rowid     INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp INTEGER NOT NULL,
                token     TEXT    NOT NULL,
                user      TEXT    NOT NULL,
                ttl       INTEGER NOT NULL,
                message   TEXT    NOT NULL,
                title     TEXT    NOT NULL,
                failed    INTEGER NOT NULL DEFAULT 0
            )
            "#,
            vec![],
        );

        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            PushWorker::worker_loop(rx, stop_flag)
        });

        PushWorker { tx, stop, handle: Mutex::new(Some(handle)) }
    }

    fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.tx.send(Message::Shutdown);
        if let Some(h) = self.handle.lock().unwrap().take() {
            let _ = h.join();
        }
        console_print("Push worker shutdown complete.", "debug");
    }

    fn worker_loop(rx: Receiver<Message>, stop: Arc<AtomicBool>) {
        let client = Client::new();
        let mut interval = Duration::from_millis(100);

        while !stop.load(Ordering::SeqCst) {
            if let Ok(Message::Shutdown) = rx.try_recv() {
                break;
            }

            if let Ok(rows) = execute(
                "SELECT rowid, timestamp, token, user, ttl, message, title \
                 FROM push WHERE failed = 0 ORDER BY timestamp",
                vec![],
            ) {
                for row in rows {
                    let data = PushData {
                        rowid:     match &row[0] { SqlValue::Integer(i) => *i, _ => continue },
                        timestamp: match &row[1] { SqlValue::Integer(i) => *i, _ => continue },
                        token:     match &row[2] { SqlValue::Text(s) => s.clone(), _ => continue },
                        user:      match &row[3] { SqlValue::Text(s) => s.clone(), _ => continue },
                        ttl:       match &row[4] { SqlValue::Integer(i) => *i, _ => 86400 },
                        message:   match &row[5] { SqlValue::Text(s) => s.clone(), _ => continue },
                        title:     match &row[6] { SqlValue::Text(s) => s.clone(), _ => continue },
                    };

                    let (sent, permanent) = send_push_with_retry(&client, &data);
                    if sent {
                        let _ = execute_non_query(
                            "DELETE FROM push WHERE rowid = ?1",
                            vec![SqlValue::Integer(data.rowid)],
                        );
                        console_print(&format!("Sent push '{}'", data.title), "debug");
                    } else if permanent {
                        let _ = execute_non_query(
                            "UPDATE push SET failed = 1 WHERE rowid = ?1",
                            vec![SqlValue::Integer(data.rowid)],
                        );
                        console_print(&format!("Permanent failure for '{}'", data.title), "error");
                    } else {
                        console_print(&format!("Connectivity issue for '{}', will retry", data.title), "warning");
                    }
                }
                interval = Duration::from_millis(100);
            } else {
                interval = std::cmp::min(interval * 2, Duration::from_secs(5));
            }

            thread::sleep(interval);
        }
    }
}

/// Helper: send one notification with retries & exponential backoff.
fn send_push_with_retry(client: &Client, data: &PushData) -> (bool, bool) {
    let mut attempt = 0;
    let mut delay = Duration::from_secs(BASE_DELAY_SECS);
    let mut last_err: Option<ReqwestError> = None;

    while attempt < MAX_RETRIES {
        match client
            .post("https://api.pushover.net/1/messages.json")
            .form(&[
                ("token",     data.token.clone()),
                ("user",      data.user.clone()),
                ("ttl",       data.ttl.to_string()),
                ("message",   data.message.clone()),
                ("title",     data.title.clone()),
                ("timestamp", data.timestamp.to_string()),
            ])
            .send()
        {
            Ok(resp) if resp.status().is_success() => {
                return (true, false)
            }

            Ok(resp) => {
                console_print(
                    &format!(
                        "API error [{}] on attempt {} for '{}'",
                        resp.status(), attempt + 1, data.title
                    ),
                    "error",
                );
                break;
            }

            Err(e) => {
                console_print(
                    &format!(
                        "{} on attempt {} for '{}': {}",
                        if e.is_connect() || e.is_timeout() { "Connectivity" } else { "Request" },
                        attempt + 1,
                        data.title,
                        e
                    ),
                    "error",
                );
                last_err = Some(e);
            }
        }

        attempt += 1;
        thread::sleep(delay);
        delay *= 2;
    }

    if let Some(e) = last_err {
        if e.is_connect() || e.is_timeout() {
            (false, false)
        } else {
            (false, true)
        }
    } else {
        (false, true)
    }
}

/// Global, lazily‑initialized push worker.
static PUSH_WORKER: Lazy<PushWorker> = Lazy::new(PushWorker::init);

/// Builder for sending a push notification.
/// Only title and message are required.
pub struct PushBuilder {
    title:     String,
    message:   String,
    timestamp: i64,
    token:     String,
    user:      String,
    ttl:       i64,
}

impl PushBuilder {
    /// Begin a new PushBuilder with defaults from config.
    pub fn new<T, M>(title: T, message: M) -> Self
    where
        T: Into<String>,
        M: Into<String>,
    {
        let cfg = Config::get();
        let po = cfg
            .get_subsection("Pushover", "notifications")
            .expect("Missing 'Pushover->notifications' subsection in config");

        // Extract token and user as strings
        let default_token = po.get("token")
            .and_then(Value::as_str)
            .expect("Missing or non‑string `token` in Pushover->notifications")
            .to_owned();
        let default_user = po.get("user")
            .and_then(Value::as_str)
            .expect("Missing or non‑string `user` in Pushover->notifications")
            .to_owned();

        PushBuilder {
            title:     title.into(),
            message:   message.into(),
            timestamp: Utc::now().timestamp(),
            token:     default_token,
            user:      default_user,
            ttl:       86_400,
        }
    }

    /// Override TTL (in seconds).
    pub fn ttl(mut self, ttl: i64) -> Self {
        self.ttl = ttl;
        self
    }

    /// Override timestamp.
    pub fn timestamp(mut self, ts: i64) -> Self {
        self.timestamp = ts;
        self
    }

    /// Override token.
    pub fn token<S: Into<String>>(mut self, tok: S) -> Self {
        self.token = tok.into();
        self
    }

    /// Override user.
    pub fn user<S: Into<String>>(mut self, usr: S) -> Self {
        self.user = usr.into();
        self
    }

    /// Finalize and enqueue the push (with splitting).
    pub fn send(self) {
        let mut idx = 0;
        let total = ((self.message.len() + MAX_CHARS - 1) / MAX_CHARS) as i64;

        for chunk in self.message.as_bytes().chunks(MAX_CHARS) {
            let text = String::from_utf8_lossy(chunk).into_owned();
            let part_title = if total > 1 {
                format!("{} ({}/{})", self.title, idx + 1, total)
            } else {
                self.title.clone()
            };

            let _ = execute_non_query(
                "INSERT INTO push (timestamp, token, user, ttl, message, title, failed) \
                 VALUES (?1,?2,?3,?4,?5,?6,0)",
                vec![
                    SqlValue::Integer(self.timestamp + idx),
                    SqlValue::Text(self.token.clone()),
                    SqlValue::Text(self.user.clone()),
                    SqlValue::Integer(self.ttl),
                    SqlValue::Text(text),
                    SqlValue::Text(part_title),
                ],
            );

            idx += 1;
        }

        // Ensure the worker thread is running
        Lazy::force(&PUSH_WORKER);
    }
}

/// Convenience function for the common case.
pub fn push(title: &str, message: &str) {
    PushBuilder::new(title, message).send();
}

/// Public API: shut down the push worker.
pub fn shutdown_push_worker() {
    PUSH_WORKER.shutdown();
}

/// Force the push subsystem up (create table, spawn worker, scheduler)
pub fn initialize() {
    Lazy::force(&PUSH_WORKER);
    console_print("Push worker initialized", "debug");
}
