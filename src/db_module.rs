// src/db_module.rs

use once_cell::sync::Lazy;
use rusqlite::{Connection, OpenFlags, types::Value as SqliteValue, ToSql};
use std::{
    path::PathBuf,
    sync::{
        mpsc::{self, Receiver, Sender},
        Mutex,
    },
    thread::{self, JoinHandle},
};
use thiserror::Error;

use crate::config_module::Config;

/// An owned SQLite value (integer, real, text, blob, or NULL).
#[derive(Debug, Clone)]
pub enum SqlValue {
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
    Null,
}

impl From<SqlValue> for SqliteValue {
    fn from(v: SqlValue) -> SqliteValue {
        match v {
            SqlValue::Integer(i) => SqliteValue::Integer(i),
            SqlValue::Real(f)    => SqliteValue::Real(f),
            SqlValue::Text(s)    => SqliteValue::Text(s),
            SqlValue::Blob(b)    => SqliteValue::Blob(b),
            SqlValue::Null       => SqliteValue::Null,
        }
    }
}

impl From<SqliteValue> for SqlValue {
    fn from(v: SqliteValue) -> SqlValue {
        match v {
            SqliteValue::Integer(i) => SqlValue::Integer(i),
            SqliteValue::Real(f)    => SqlValue::Real(f),
            SqliteValue::Text(s)    => SqlValue::Text(s),
            SqliteValue::Blob(b)    => SqlValue::Blob(b),
            SqliteValue::Null       => SqlValue::Null,
        }
    }
}

/// Errors returned by the DB manager.
#[derive(Debug, Error)]
pub enum DbError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("task send error: {0}")]
    Send(String),

    #[error("task receive error: {0}")]
    Recv(String),
}

type Task = Box<dyn FnOnce(&Connection) + Send + 'static>;

enum Message {
    Job(Task),
    Shutdown,
}

/// Core manager that serializes all DB operations on one thread.
pub struct DbManager {
    tx:     Sender<Message>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl DbManager {
    /// Spawn the worker thread and open the SQLite connection.
    pub fn new(db_path: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel();
        let handle = thread::spawn(move || worker_loop(db_path, rx));

        DbManager {
            tx,
            handle: Mutex::new(Some(handle)),
        }
    }

    /// Internal helper: package a closure, send it to the worker, and wait for its response.
    fn submit<R>(
        &self,
        f: impl FnOnce(&Connection) -> Result<R, DbError> + Send + 'static,
    ) -> Result<R, DbError>
    where
        R: Send + 'static,
    {
        let (rsp_tx, rsp_rx) = mpsc::channel();

        let job: Task = Box::new(move |conn: &Connection| {
            let res = f(conn);
            let _ = rsp_tx.send(res);
        });

        self.tx
            .send(Message::Job(job))
            .map_err(|e| DbError::Send(e.to_string()))?;

        rsp_rx.recv().map_err(|e| DbError::Recv(e.to_string()))?
    }

    /// SELECT-style query: returns rows of columns, each as `SqlValue`.
    pub fn execute<S>(&self, sql: S, params: Vec<SqlValue>) -> Result<Vec<Vec<SqlValue>>, DbError>
    where
        S: Into<String>,
    {
        let sql = sql.into();
        self.submit(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let col_count = stmt.column_count();

            let sqlite_params: Vec<SqliteValue> =
                params.into_iter().map(Into::into).collect();
            let to_sql_refs: Vec<&dyn ToSql> =
                sqlite_params.iter().map(|v| v as &dyn ToSql).collect();

            let mut rows = if to_sql_refs.is_empty() {
                stmt.query([])?
            } else {
                stmt.query(to_sql_refs.as_slice())?
            };

            let mut results = Vec::new();
            while let Some(row) = rows.next()? {
                let mut record = Vec::with_capacity(col_count);
                for i in 0..col_count {
                    let raw: SqliteValue = row.get(i)?;
                    record.push(SqlValue::from(raw));
                }
                results.push(record);
            }
            Ok(results)
        })
    }

    /// INSERT/UPDATE/DELETE: returns `()` on success.
    pub fn execute_non_query<S>(
        &self,
        sql: S,
        params: Vec<SqlValue>,
    ) -> Result<(), DbError>
    where
        S: Into<String>,
    {
        let sql = sql.into();
        self.submit(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let sqlite_params: Vec<SqliteValue> =
                params.into_iter().map(Into::into).collect();
            let to_sql_refs: Vec<&dyn ToSql> =
                sqlite_params.iter().map(|v| v as &dyn ToSql).collect();

            if to_sql_refs.is_empty() {
                stmt.execute([])?;
            } else {
                stmt.execute(to_sql_refs.as_slice())?;
            }
            Ok(())
        })
    }

    /// Signal the worker to exit and wait for it.
    pub fn shutdown(&self) {
        let _ = self.tx.send(Message::Shutdown);
        if let Some(handle) = self.handle.lock().unwrap().take() {
            let _ = handle.join();
        }
    }
}

fn worker_loop(db_path: PathBuf, rx: Receiver<Message>) {
    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )
    .expect("Cannot open SQLite database");
    conn.pragma_update(None, "journal_mode", &"WAL")
        .expect("Cannot set WAL mode");

    while let Ok(msg) = rx.recv() {
        match msg {
            Message::Job(task)    => task(&conn),
            Message::Shutdown     => break,
        }
    }
    // connection drops here
}

/// Read `main.db_name` from the config and construct our singleton.
static DB_MANAGER: Lazy<DbManager> = Lazy::new(|| {
    // Load and validate config
    let cfg      = Config::get();
    let main_sec = cfg
        .get_section("main")
        .expect("Missing [main] section in config");
    let db_name  = main_sec
        .get("db_name")
        .and_then(|v| v.as_str())
        .expect("Missing `db_name` in [main] section");

    // Build a path alongside the running exe
    let mut path = std::env::current_exe().unwrap();
    path.pop();
    path.push(db_name);

    DbManager::new(path)
});

/// Executes a SELECT and returns rows × columns of `SqlValue`.
pub fn execute<S>(sql: S, params: Vec<SqlValue>) -> Result<Vec<Vec<SqlValue>>, DbError>
where
    S: Into<String>,
{
    DB_MANAGER.execute(sql, params)
}

/// Executes INSERT/UPDATE/DELETE. Returns `()` on success.
pub fn execute_non_query<S>(sql: S, params: Vec<SqlValue>) -> Result<(), DbError>
where
    S: Into<String>,
{
    DB_MANAGER.execute_non_query(sql, params)
}

/// Shutdown the DB‑manager thread cleanly.
pub fn shutdown() {
    DB_MANAGER.shutdown();
}

/// Force the DB singleton to start up (open file, spawn thread)
pub fn initialize() {
    Lazy::force(&DB_MANAGER);
}