use once_cell::sync::Lazy;
use serde::Deserialize;
use serde_yaml;
use colored::*;
use std::{fs, process::exit};
use std::collections::BTreeMap;

use crate::log_module::set_log_level;

/// 1) Library defaults, baked in at compile time:
pub const DEFAULT_REQUIRED_KEYS_YAML: &str = include_str!("../required_keys.yaml");

/// 2) The *merged* YAML (default + app override), initialized by the macro below.
///    If the macro isn’t invoked, we fall back to `DEFAULT_REQUIRED_KEYS_YAML` verbatim.
static MERGED_REQUIRED_KEYS_YAML: Lazy<String> =
    Lazy::new(|| DEFAULT_REQUIRED_KEYS_YAML.to_string());

/// 3) Macro for the *consuming* crate to invoke *in its own code* (e.g. at top of `main.rs`):
///
/// ```rust
/// use my_utils::include_app_required_keys;
/// include_app_required_keys!("required_keys.yaml");
/// ```
#[macro_export]
macro_rules! include_app_required_keys {
    ($path:literal) => {
        #[doc(hidden)]
        static MERGED_REQUIRED_KEYS_YAML: $crate::Lazy<String> =
            $crate::Lazy::new(|| {
                let mut s = String::from($crate::config_module::DEFAULT_REQUIRED_KEYS_YAML);
                s.push('\n');
                s.push_str(include_str!($path));
                s
            });
    };
}

/// Schema for required keys: section -> subsection -> list of keys
#[derive(Debug, Deserialize)]
pub struct RequiredKeysSchema(
    /// maps top-level section name to its subsections
    pub BTreeMap<String, BTreeMap<String, Vec<String>>>
);

static REQUIRED_KEYS: Lazy<RequiredKeysSchema> = Lazy::new(|| {
    serde_yaml::from_str(&MERGED_REQUIRED_KEYS_YAML)
        .unwrap_or_else(|e| {
            eprintln!(
                "{}",
                format!("Error: invalid required‑keys YAML: {}", e).red()
            );
            exit(1);
        })
});

/// Schema for application config values: section -> subsection -> key -> value
#[derive(Debug, Deserialize)]
pub struct AppConfig(
    pub BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>
);

/// Load (or write a blank) `config.yaml` beside the running exe, then parse it.
fn load_config() -> AppConfig {
    // locate config.yaml next to exe…
    let mut path = std::env::current_exe().unwrap_or_else(|e| {
        eprintln!("{}", format!("Error: cannot find exe path: {}", e).red());
        exit(1);
    });
    path.pop();
    path.push("config.yaml");

    // if missing, generate a template and exit
    if !path.exists() {
        let mut template = BTreeMap::new();
        for (section, subs) in &REQUIRED_KEYS.0 {
            let mut sub_map = BTreeMap::new();
            for (subsec, keys) in subs {
                let mut key_map = BTreeMap::new();
                for key in keys {
                    key_map.insert(key.clone(), String::new());
                }
                sub_map.insert(subsec.clone(), key_map);
            }
            template.insert(section.clone(), sub_map);
        }
        let yaml = serde_yaml::to_string(&template).unwrap_or_else(|e| {
            eprintln!("{}", format!("Error: cannot serialize blank config: {}", e).red());
            exit(1);
        });
        fs::write(&path, yaml).unwrap_or_else(|e| {
            eprintln!("{}", format!("Error: cannot write '{}': {}", path.display(), e).red());
            exit(1);
        });
        eprintln!(
            "{}",
            format!(
                "No config.yaml found—wrote a template to '{}'—please fill it in and restart.",
                path.display()
            )
            .yellow()
        );
        exit(1);
    }

    // read & parse existing
    let contents = fs::read_to_string(&path).unwrap_or_else(|e| {
        eprintln!("{}", format!("Error: cannot read '{}': {}", path.display(), e).red());
        exit(1);
    });
    let cfg: AppConfig = serde_yaml::from_str(&contents).unwrap_or_else(|e| {
        eprintln!("{}", format!("Error: cannot parse YAML '{}': {}", path.display(), e).red());
        exit(1);
    });
    cfg
}

/// Verify every required section/subsection/key is present, or exit.
fn validate_config(cfg: &AppConfig) {
    for (section, subs) in &REQUIRED_KEYS.0 {
        let sec_map = cfg.0.get(section).unwrap_or_else(|| {
            eprintln!("{}", format!("Error: missing '{}' section", section).red());
            exit(1);
        });
        for (subsec, keys) in subs {
            let sub_map = sec_map.get(subsec).unwrap_or_else(|| {
                eprintln!("{}", format!("Error: missing '{}' subsection in '{}' section", subsec, section).red());
                exit(1);
            });
            for key in keys {
                if !sub_map.contains_key(key) {
                    eprintln!(
                        "{}",
                        format!("Error: missing key '{}' under '{} -> {}'", key, section, subsec).red()
                    );
                    exit(1);
                }
            }
        }
    }
}

/// The global `Config` singleton.
pub struct Config {
    inner: AppConfig,
}

impl Config {
    fn new() -> Self {
        let mapping = load_config();
        validate_config(&mapping);

        // set global log level from main.log_level (if present)
        if let Some(main_sec) = mapping.0.get("main") {
            if let Some(logging_sec) = main_sec.get("logging") {
                if let Some(level) = logging_sec.get("log_level") {
                    set_log_level(level);
                }
            }
        }

        Config { inner: mapping }
    }

    /// Get the singleton (initializes once).
    pub fn get() -> &'static Self {
        static INSTANCE: Lazy<Config> = Lazy::new(Config::new);
        &INSTANCE
    }

    /// Return the raw AppConfig mapping.
    pub fn get_all(&self) -> &BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>> {
        &self.inner.0
    }

    /// Get a subsection map.
    pub fn get_subsection(&self, section: &str, subsection: &str) -> Option<&BTreeMap<String, String>> {
        self.inner.0.get(section)?.get(subsection)
    }
}
