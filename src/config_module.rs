// src/config_module.rs

use once_cell::sync::Lazy;
use serde_yaml::{Mapping, Value, to_string};
use colored::*;
use std::{fs, process::exit};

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
        // Re‑define the same static, merging library defaults + app file:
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

/// 4) Parse the merged YAML into a Vec<(section, Vec<key>)>
static REQUIRED_KEYS: Lazy<Vec<(String, Vec<String>)>> = Lazy::new(|| {
    let doc: Value = serde_yaml::from_str(&MERGED_REQUIRED_KEYS_YAML)
        .unwrap_or_else(|e| {
            eprintln!("{}", format!("Error: invalid merged required‑keys YAML: {}", e).red());
            exit(1);
        });
    let map = doc.as_mapping().unwrap_or_else(|| {
        eprintln!("{}", "Error: required_keys must be a YAML mapping".red());
        exit(1);
    });

    map.iter()
        .map(|(sec, keys)| {
            let section = sec.as_str().unwrap().to_string();
            let seq = keys.as_sequence().unwrap_or_else(|| {
                eprintln!(
                    "{}",
                    format!("Error: '{}' must map to a YAML sequence", section).red()
                );
                exit(1);
            });
            let key_list = seq.iter().map(|v| v.as_str().unwrap().to_string()).collect();
            (section, key_list)
        })
        .collect()
});

/// Load (or write a blank) `config.yaml` beside the running exe, then parse it.
fn load_config() -> Mapping {
    // locate config.yaml next to exe…
    let mut path = std::env::current_exe().unwrap_or_else(|e| {
        eprintln!("{}", format!("Error: cannot find exe path: {}", e).red());
        exit(1);
    });
    path.pop();
    path.push("config.yaml");

    // if missing, write out a blank template from our fixed schema and exit
    if !path.exists() {
        let mut default_map = Mapping::new();
        for (section, keys) in REQUIRED_KEYS.iter() {
            let mut section_map = Mapping::new();
            for key in keys {
                section_map.insert(Value::String(key.clone()), Value::String(String::new()));
            }
            default_map.insert(Value::String(section.clone()), Value::Mapping(section_map));
        }
        let yaml = to_string(&Value::Mapping(default_map)).unwrap_or_else(|e| {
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
    let doc: Value = serde_yaml::from_str(&contents).unwrap_or_else(|e| {
        eprintln!("{}", format!("Error: cannot parse YAML '{}': {}", path.display(), e).red());
        exit(1);
    });
    doc.as_mapping().cloned().unwrap_or_else(|| {
        eprintln!("{}", format!("Error: top‑level of '{}' not a mapping", path.display()).red());
        exit(1);
    })
}

/// Verify every section/key from our *fixed* schema is present, or exit.
fn validate_config(cfg: &Mapping) {
    for (section, keys) in REQUIRED_KEYS.iter() {
        let sec_map = cfg
            .get(&Value::String(section.clone()))
            .and_then(Value::as_mapping)
            .unwrap_or_else(|| {
                eprintln!("{}", format!("Error: missing '{}' section", section).red());
                exit(1);
            });
        for key in keys {
            if !sec_map.contains_key(&Value::String(key.clone())) {
                eprintln!(
                    "{}",
                    format!("Error: missing key '{}' in '{}' section", key, section).red()
                );
                exit(1);
            }
        }
    }
}

/// The global `Config` singleton.
pub struct Config {
    inner: Mapping,
}

impl Config {
    fn new() -> Self {
        let mapping = load_config();
        validate_config(&mapping);

        // set global log level from main.log_level
        if let Some(Value::Mapping(main_map)) = mapping.get(&Value::String("main".into())) {
            if let Some(Value::String(level)) = main_map.get(&Value::String("log_level".into()))
            {
                set_log_level(level);
            }
        }

        Config { inner: mapping }
    }

    /// Get the singleton (initializes once).
    pub fn get() -> &'static Self {
        static INSTANCE: Lazy<Config> = Lazy::new(Config::new);
        &INSTANCE
    }

    /// Return a section as a `Mapping`.
    pub fn get_section(&self, section: &str) -> Option<&Mapping> {
        self.inner
            .get(&Value::String(section.to_string()))
            .and_then(Value::as_mapping)
    }

    /// Return the entire raw mapping.
    pub fn get_all(&self) -> &Mapping {
        &self.inner
    }
}