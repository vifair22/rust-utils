# MyUtils

A collection of utilities for Rust applications, providing:

- **Asynchronous SQLite DB access** (`db_module`)
- **Asynchronous console + database logging** (`log_module`)
- **Compile‑time‑merged YAML configuration** (`config_module`)
- **Background Pushover notifications with retry** (`push_module`)
- **Zero‑boilerplate startup & clean shutdown** via `AppGuard`

---

## Installation

In your application’s `Cargo.toml`:

```toml
[dependencies]
my_utils = { path = "../my_utils" }
```

---

## Quick Start

1. **Create** `src/required_keys.yaml` in your app to list any extra config sections/keys.  
2. **Edit** your `src/main.rs`:

   ```rust
   use my_utils::{
       include_app_required_keys,
       AppGuard,
       console_print,
       push,
   };

   // Merge library defaults + your app’s schema at compile time:
   include_app_required_keys!("required_keys.yaml");

   fn main() {
       // Initialize DB → Logging → Push, returns guard for clean shutdown:
       let _guard = AppGuard::init();

       console_print("Starting up", "info");

       // … your application logic …

       push("Hello", "This message will be sent via Pushover");
       console_print("Shutting down", "info");
       // `_guard` is dropped here → subsystems shut down in reverse order.
   }
   ```

3. **Build** and **run**:

   ```bash
   cargo build --release
   ./target/release/your_app
   ```

   On first run, if no `config.yaml` exists next to the binary, a blank template covering _all_ required keys (library + app) will be written out, and the program will exit. Fill in the values and rerun.

---

## Modules & Public API

### `db_module`

- **`execute(sql: &str, params: Vec<SqlValue>) -> Result<Vec<Vec<SqlValue>>, DbError>`**  
  Run a `SELECT`‑style query on a background thread; returns all rows.

- **`execute_non_query(sql: &str, params: Vec<SqlValue>) -> Result<(), DbError>`**  
  Run `INSERT`/`UPDATE`/`DELETE`.

- **`shutdown()`**  
  Cleanly stops the DB thread (automatically called by `AppGuard`).

- **Types**  
  - `SqlValue` (enum covering INTEGER / REAL / TEXT / BLOB / NULL)  
  - `DbError` (wrapper around SQLite errors and channel send/recv errors)

---

### `log_module`

- **`console_print(msg: &str, level: &str)`**  
  Prints timestamped, colorized messages to stdout and enqueues them for asynchronous insertion into the `logs` table.

- **`set_log_level(level: &str)`**  
  Dynamically raise or lower the active log level (`"debug"`, `"info"`, `"warning"`, `"error"`).

- **`shutdown_logger()`**  
  Flushes any pending log writes and stops the logging thread (automatically called by `AppGuard`).

---

### `config_module`

- **`include_app_required_keys!("path/to/your/src/required_keys.yaml")`**  
  Macro to merge library defaults (from `required_keys.yaml`) with your application’s extra sections/keys at compile time.  
  Place this at the top of your **`main.rs`** (before any calls to `Config::get()`):

  ```rust
  // src/main.rs
  use my_utils::include_app_required_keys;
  include_app_required_keys!("required_keys.yaml");
  ```

- **`Config::get() -> &Config`**  
  - **First call**: writes a blank `config.yaml` (with all required keys) next to the executable, dumps the expected schema to the console, then exits so you can fill it in.  
  - **Subsequent calls**: reads & parses `config.yaml`, validates that every required key is present **and** non‑empty (empty strings or empty lists cause a fatal error), calls `set_log_level(...)` on `main->logging->log_level`, and returns a singleton `&Config`.

- **Accessors**  

  After `Config::get()` has run, you can fetch values from your filled‑in `config.yaml`:

  ```rust
  use serde_yaml::Value;
  use my_utils::config_module::Config;

  // 1) Get a simple string
  let db_name: &str = Config::get()
      .get_str("main", "database", "db_name");
  println!("Database file: {}", db_name);

  // 2) Get a list of strings
  let raid_hosts: Vec<&str> = Config::get()
      .get_str_list("Shutdown_targets", "UnRaid", "hosts");
  for h in raid_hosts {
      println!("Will shut down host: {}", h);
  }

  // 3) If you need raw access to arbitrary YAML values:
  if let Some(sub) = Config::get().get_subsection("Control", "UPS") {
      // sub: &IndexMap<String, Value>
      for (key, val) in sub.iter() {
          println!("{} → {:?}", key, val);
      }
  }

  // 4) Or fetch the entire nested map
  let all: &IndexMap<_, _> = Config::get().get_all();
  ```

- **Signatures**  
  ```rust
  impl Config {
      /// Pull a required string (dies if missing or not a string).
      pub fn get_str(&self, section: &str, subsection: &str, key: &str) -> &str;

      /// Pull a required list of strings (dies if missing or not a sequence of strings).
      pub fn get_str_list(&self, section: &str, subsection: &str, key: &str) -> Vec<&str>;

      /// Raw map: key → arbitrary YAML `Value`.
      pub fn get_subsection(
          &self,
          section: &str,
          subsection: &str
      ) -> Option<&IndexMap<String, serde_yaml::Value>>;

      /// Entire nested map: section → subsection → (key → `Value`)
      pub fn get_all(
          &self
      ) -> &IndexMap<String, IndexMap<String, IndexMap<String, serde_yaml::Value>>>;
  }
  ```
---

### `push_module`

- **`push(title: &str, message: &str)`**  
  Convenience wrapper around a builder. Queues a message (splitting it if >1024 chars) into the `push` table for the background worker.

- **`PushBuilder::new(title: &str, message: &str)`**  
  A builder for fully customizing Pushover notifications before sending. Methods:

  - `new<T, M>(title: T, message: M) -> PushBuilder`\
    Creates a new builder, seeding `token` and `user` from the `Pushover->Pushover` config subsection; `timestamp` default is now.
  - `.ttl(ttl: i64) -> Self`\
    Override time‑to‑live in seconds. Default: 86 400.
  - `.timestamp(ts: i64) -> Self`\
    Override the UNIX timestamp for the notification. Default: current UTC time.
  - `.token(tok: impl Into<String>) -> Self`\
    Override the API token.
  - `.user(usr: impl Into<String>) -> Self`\
    Override the user key.
  - `.send()`\
    Finalize and enqueue (with splitting if necessary) into the `push` table. Automatically starts the push worker if not already running.

  **Example:**

  ```rust
  PushBuilder::new("Alert", "This is a very important message")
      .ttl(3600)
      .token("custom_api_token")
      .user("custom_user_key")
      .send();
  ```

- **`shutdown_push_worker()`**  
  Stops the push worker thread, ensuring all queued notifications have been sent or marked failed (automatically called by `AppGuard`).

---

## Clean Startup & Shutdown with `AppGuard`

Rather than scattering `initialize()` and `shutdown_*()` calls, simply do:

```rust
let _guard = AppGuard::init();
```

- **On creation**:  
  1. Opens/creates SQLite database & starts the DB thread  
  2. Creates the `logs` table & starts the logger thread  
  3. Creates the `push` table & starts the push worker thread  

- **On drop** (when `_guard` goes out of scope at the end of `main`):  
  1. Flushes & stops the logger  
  2. Stops the push worker  
  3. Stops the DB thread  

This guarantees a clean, ordered teardown _before_ Rust destroys statics or kills remaining threads.

---

## Extended Schema Workflow

1. **Library defaults** are defined in `my_utils/required_keys.yaml`:

   ```yaml
  main:
    logging:
      - log_level
    database:
      - db_name
  Pushover:
    notifications:
      - token
      - user
   ```

2. **App‑specific additions** go in your own `src/required_keys.yaml`:

   ```yaml

   OpenAI:
      auth:
        - token
        - key
      prompt:
        - sys_prompt
   ```

3. **Compile time merge**:  
   `include_app_required_keys!("required_keys.yaml")` reads both files and bakes a single schema into your binary.

4. **First run** (no `config.yaml` next to the exe):  
   The library writes out a blank `config.yaml` covering _all_ required sections/keys and exits. Fill it in and rerun.

5. **Subsequent runs**:  
   `Config::get()` loads & validates your filled‑in `config.yaml`, then your subsystems start using those settings.