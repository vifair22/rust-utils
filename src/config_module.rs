use once_cell::sync::Lazy;
use serde::Deserialize;
use serde_yaml;
use colored::*;
use std::{fs, process::exit};
use std::collections::HashSet;
use indexmap::IndexMap;

use crate::log_module::set_log_level;

/// 1) Library defaults, baked in at compile time:
pub const DEFAULT_REQUIRED_KEYS_YAML: &str = include_str!("../required_keys.yaml");

/// 2) Optional application extension, baked in via macro (empty if not used):
pub static EXT_REQUIRED_KEYS_YAML: Lazy<String> = Lazy::new(|| String::new());

/// 3) Macro for consuming crate to supply an extension file:
///
/// ```rust
/// use my_utils::include_app_required_keys;
/// include_app_required_keys!("required_keys.yaml");
/// ```
#[macro_export]
macro_rules! include_app_required_keys {
    ($path:literal) => {
        #[doc(hidden)]
        static EXT_REQUIRED_KEYS_YAML: $crate::Lazy<String> =
            $crate::Lazy::new(|| include_str!($path).to_string());
    };
}

/// Schema for required keys: section -> subsection -> list of keys
#[derive(Debug, Deserialize)]
pub struct RequiredKeysSchema(
    /// maps top-level section name to its subsections
    pub IndexMap<String, IndexMap<String, Vec<String>>>
);

/// Merge default and extension schemas, panic on collisions
static REQUIRED_KEYS: Lazy<RequiredKeysSchema> = Lazy::new(|| {
    // Parse defaults into an insertion-ordered map
    let mut defaults: IndexMap<String, IndexMap<String, Vec<String>>> =
        serde_yaml::from_str(DEFAULT_REQUIRED_KEYS_YAML).unwrap_or_else(|e| {
            eprintln!("{}", format!("Error: invalid default required_keys.yaml: {}", e).red());
            exit(1);
        });
    
    // Parse extension, if any
    if !EXT_REQUIRED_KEYS_YAML.trim().is_empty() {
        let ext: IndexMap<String, IndexMap<String, Vec<String>>> =
            serde_yaml::from_str(&*EXT_REQUIRED_KEYS_YAML).unwrap_or_else(|e| {
                eprintln!("{}", format!("Error: invalid extension required_keys.yaml: {}", e).red());
                exit(1);
            });

        for (section, ext_submap) in ext {
            if let Some(def_submap) = defaults.get_mut(&section) {
                // Section exists: disallow duplicate subsections and keys
                for (subsec, keys) in ext_submap {
                    if def_submap.contains_key(&subsec) {
                        panic!("Extension attempted to override default subsection `{}` in section `{}`", subsec, section);
                    }
                    let mut seen = HashSet::new();
                    for key in &keys {
                        if !seen.insert(key) {
                            panic!("Extension attempted duplicate key `{}` in subsection `{}` of section `{}`", key, subsec, section);
                        }
                    }
                    def_submap.insert(subsec, keys);
                }
            } else {
                // New section: disallow duplicate keys within each subsection
                for (subsec, keys) in &ext_submap {
                    let mut seen = HashSet::new();
                    for key in keys {
                        if !seen.insert(key) {
                            panic!("Extension attempted duplicate key `{}` in subsection `{}` of new section `{}`", key, subsec, section);
                        }
                    }
                }
                defaults.insert(section, ext_submap);
            }
        }
    }

    RequiredKeysSchema(defaults)
});

/// Schema for application config values: section -> subsection -> key -> value
#[derive(Debug, Deserialize)]
pub struct AppConfig(
    pub IndexMap<String, IndexMap<String, IndexMap<String, String>>>
);

/// Load (or write a blank) `config.yaml` beside the running exe, then parse it.
fn load_config() -> AppConfig {
    let mut path = std::env::current_exe().unwrap_or_else(|e| {
        eprintln!("{}", format!("Error: cannot find exe path: {}", e).red());
        exit(1);
    });
    path.pop();
    path.push("config.yaml");

    if !path.exists() {
        let mut template: IndexMap<String, IndexMap<String, IndexMap<String, String>>> = IndexMap::new();
        for (section, subs) in &REQUIRED_KEYS.0 {
            let mut sub_map: IndexMap<String, IndexMap<String, String>> = IndexMap::new();
            for (subsec, keys) in subs {
                let mut key_map: IndexMap<String, String> = IndexMap::new();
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
                eprintln!("{}", format!(
                    "Error: missing '{}' subsection in '{}' section",
                    subsec, section
                ).red());
                exit(1);
            });

            for key in keys {
                // 1) ensure the key is present
                let val = sub_map.get(key).unwrap_or_else(|| {
                    eprintln!(
                        "{}",
                        format!("Error: missing key '{}' under '{} -> {}'", key, section, subsec).red()
                    );
                    exit(1);
                });
                // 2) ensure the value is not empty
                if val.trim().is_empty() {
                    eprintln!(
                        "{}",
                        format!("Error: value for key '{}' under '{} -> {}' is empty", key, section, subsec).red()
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

        if let Some(main_sec) = mapping.0.get("main") {
            if let Some(logging_sec) = main_sec.get("logging") {
                if let Some(level) = logging_sec.get("log_level") {
                    set_log_level(level);
                }
            }
        }

        Config { inner: mapping }
    }

    pub fn get() -> &'static Self {
        static INSTANCE: Lazy<Config> = Lazy::new(Config::new);
        &INSTANCE
    }

    pub fn get_all(&self) -> &IndexMap<String, IndexMap<String, IndexMap<String, String>>> {
        &self.inner.0
    }

    pub fn get_subsection(&self, section: &str, subsection: &str) -> Option<&IndexMap<String, String>> {
        self.inner.0.get(section)?.get(subsection)
    }
}
