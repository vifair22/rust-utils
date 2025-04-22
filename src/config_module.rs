use once_cell::sync::{Lazy, OnceCell};
use serde::Deserialize;
use serde_yaml::{self, Value};
use colored::Colorize;
use std::{fs, process::exit};
use std::collections::HashSet;
use indexmap::IndexMap;

use crate::log_module::set_log_level;

/// 1) Library defaults, baked in at compile time:
///    always include the built-in `required_keys.yaml`.
pub const DEFAULT_REQUIRED_KEYS_YAML: &str = include_str!("../required_keys.yaml");

/// 2) Optional application extension, set by `include_app_required_keys!` in the importing crate.
pub static EXT_REQUIRED_KEYS: OnceCell<String> = OnceCell::new();

/// Public helper in the library to print a fatal error (in red) and exit.
pub fn extension_error_and_exit(msg: &str) -> ! {
    eprintln!("{}", msg.red());
    exit(1);
}

/// 3) Macro for consuming crate to supply an extension file:
///    **MUST** be invoked inside a function body (e.g. at the top of `main()`).
#[macro_export]
macro_rules! include_app_required_keys {
    ($path:literal) => {
        let _ = $crate::config_module::EXT_REQUIRED_KEYS
            .set(include_str!($path).to_string())
            .unwrap_or_else(|_| {
                $crate::config_module::extension_error_and_exit(
                    "Error: include_app_required_keys! called multiple times",
                )
            });
    };
}

/// Internal: the merged schema of default + optional extension.
static REQUIRED_KEYS: Lazy<RequiredKeysSchema> = Lazy::new(|| {
    let mut defaults: IndexMap<String, IndexMap<String, Vec<String>>> =
        serde_yaml::from_str(DEFAULT_REQUIRED_KEYS_YAML).unwrap_or_else(|e| {
            extension_error_and_exit(&format!(
                "Error: invalid default required_keys.yaml: {}",
                e
            ));
        });

    if let Some(ext_yaml) = EXT_REQUIRED_KEYS.get() {
        if !ext_yaml.trim().is_empty() {
            let ext: IndexMap<String, IndexMap<String, Vec<String>>> =
                serde_yaml::from_str(ext_yaml).unwrap_or_else(|e| {
                    extension_error_and_exit(&format!(
                        "Error: invalid extension required_keys.yaml: {}",
                        e
                    ));
                });

            for (section, ext_submap) in ext {
                if let Some(def_submap) = defaults.get_mut(&section) {
                    for (subsec, keys) in ext_submap {
                        if def_submap.contains_key(&subsec) {
                            panic!(
                                "Extension attempted to override default subsection `{}` in section `{}`",
                                subsec, section
                            );
                        }
                        let mut seen = HashSet::new();
                        for key in &keys {
                            if !seen.insert(key) {
                                panic!(
                                    "Extension attempted duplicate key `{}` in subsection `{}` of section `{}`",
                                    key, subsec, section
                                );
                            }
                        }
                        def_submap.insert(subsec, keys);
                    }
                } else {
                    for (subsec, keys) in &ext_submap {
                        let mut seen = HashSet::new();
                        for key in keys {
                            if !seen.insert(key) {
                                panic!(
                                    "Extension attempted duplicate key `{}` in subsection `{}` of new section `{}`",
                                    key, subsec, section
                                );
                            }
                        }
                    }
                    defaults.insert(section, ext_submap);
                }
            }
        }
    }

    RequiredKeysSchema(defaults)
});

/// A simple wrapper for our merged schema.
#[derive(Debug, Deserialize)]
pub struct RequiredKeysSchema(
    /// section -> subsection -> list of keys
    pub IndexMap<String, IndexMap<String, Vec<String>>>
);

/// The runtime-loaded config values, with arbitrary YAML values.
#[derive(Debug, Deserialize)]
pub struct AppConfig(
    pub IndexMap<String, IndexMap<String, IndexMap<String, Value>>> 
);

/// 1) If missing, write a blank template, dump it to console (with color), then exit.
/// 2) Otherwise read, parse & return it.
fn load_config() -> AppConfig {
    let mut path = std::env::current_exe().unwrap_or_else(|e| {
        extension_error_and_exit(&format!("Error: cannot find exe path: {}", e));
    });
    path.pop();
    path.push("config.yaml");

    if !path.exists() {
        let mut template = IndexMap::new();
        for (section, subs) in &REQUIRED_KEYS.0 {
            let mut sub_map = IndexMap::new();
            for (subsec, keys) in subs {
                let mut key_map = IndexMap::new();
                for key in keys {
                    key_map.insert(key.clone(), Value::String(String::new()));
                }
                sub_map.insert(subsec.clone(), key_map);
            }
            template.insert(section.clone(), sub_map);
        }

        let yaml = serde_yaml::to_string(&template).unwrap_or_else(|e| {
            extension_error_and_exit(&format!("Error: cannot serialize blank config: {}", e));
        });
        fs::write(&path, &yaml).unwrap_or_else(|e| {
            extension_error_and_exit(&format!("Error: cannot write '{}': {}", path.display(), e));
        });

        eprintln!(
            "{}",
            format!(
                "No config.yaml found—wrote a template to '{}'—please fill it in and restart.",
                path.display()
            )
            .yellow()
        );
        eprintln!("{}", "Expected schema:".blue().bold());
        println!("{}", yaml);
        exit(1);
    }

    let contents = fs::read_to_string(&path).unwrap_or_else(|e| {
        extension_error_and_exit(&format!("Error: cannot read '{}': {}", path.display(), e));
    });
    let cfg: AppConfig = serde_yaml::from_str(&contents).unwrap_or_else(|e| {
        extension_error_and_exit(&format!("Error: cannot parse YAML '{}': {}", path.display(), e));
    });
    cfg
}

/// Ensure every required key exists and is non-null, non-empty (for strings) or non-empty (for sequences).
fn validate_config(cfg: &AppConfig) {
    for (section, subs) in &REQUIRED_KEYS.0 {
        let sec_map = &cfg.0.get(section).unwrap_or_else(|| {
            extension_error_and_exit(&format!("Error: missing '{}' section", section));
        });
        for (subsec, keys) in subs {
            let sub_map = &sec_map.get(subsec).unwrap_or_else(|| {
                extension_error_and_exit(&format!(
                    "Error: missing '{}' subsection in '{}' section",
                    subsec, section
                ));
            });
            for key in keys {
                let val = &sub_map.get(key).unwrap_or_else(|| {
                    extension_error_and_exit(&format!(
                        "Error: missing key '{}' under '{} -> {}'",
                        key, section, subsec
                    ));
                });
                match val {
                    Value::Null => extension_error_and_exit(&format!(
                        "Error: value for key '{}' under '{} -> {}' is null",
                        key, section, subsec
                    )),
                    Value::String(s) if s.trim().is_empty() => extension_error_and_exit(&format!(
                        "Error: string value for key '{}' under '{} -> {}' is empty",
                        key, section, subsec
                    )),
                    Value::Sequence(seq) if seq.is_empty() => extension_error_and_exit(&format!(
                        "Error: list for key '{}' under '{} -> {}' is empty",
                        key, section, subsec
                    )),
                    _ => {}
                }
            }
        }
    }
}

/// Global `Config` singleton.
pub struct Config {
    inner: AppConfig,
}

impl Config {
    fn new() -> Self {
        let mapping = load_config();
        validate_config(&mapping);

        // FIX: extract a &str from the Value before calling set_log_level
        if let Some(main_sec) = mapping.0.get("main") {
            if let Some(logging_sec) = main_sec.get("logging") {
                if let Some(val) = logging_sec.get("log_level") {
                    let level_str = val
                        .as_str()
                        .unwrap_or_else(|| extension_error_and_exit(
                            "Error: 'main -> logging -> log_level' must be a string",
                        ));
                    set_log_level(level_str);
                }
            }
        }

        Config { inner: mapping }
    }

    /// Returns the singleton
    pub fn get() -> &'static Self {
        static INSTANCE: Lazy<Config> = Lazy::new(Config::new);
        &INSTANCE
    }

    /// Fetch a string value, or exit if missing/not a string.
    pub fn get_str(&self, section: &str, subsection: &str, key: &str) -> &str {
        let map = self
            .get_subsection(section, subsection)
            .unwrap_or_else(|| extension_error_and_exit(&format!(
                "Missing {} -> {} -> {}",
                section, subsection, key
            )));
        map.get(key)
            .and_then(Value::as_str)
            .unwrap_or_else(|| extension_error_and_exit(&format!(
                "{} -> {} -> {} must be a string",
                section, subsection, key
            )))
    }

    /// Fetch a list of strings, or exit if missing/not a list of strings.
    pub fn get_str_list(&self, section: &str, subsection: &str, key: &str) -> Vec<&str> {
        let map = self
            .get_subsection(section, subsection)
            .unwrap_or_else(|| extension_error_and_exit(&format!(
                "Missing {} -> {} -> {}",
                section, subsection, key
            )));
        match map.get(key) {
            Some(Value::Sequence(seq)) => seq
                .iter()
                .map(|v| {
                    v.as_str().unwrap_or_else(|| extension_error_and_exit(&format!(
                        "{} -> {} -> {} list items must be strings",
                        section, subsection, key
                    )))
                })
                .collect(),
            _ => extension_error_and_exit(&format!(
                "{} -> {} -> {} must be a list of strings",
                section, subsection, key
            )),
        }
    }

    /// Get raw subsection map
    pub fn get_subsection(
        &self,
        section: &str,
        subsection: &str,
    ) -> Option<&IndexMap<String, Value>> {
        self.inner.0.get(section)?.get(subsection)
    }

    /// Get entire nested map
    pub fn get_all(
        &self,
    ) -> &IndexMap<String, IndexMap<String, IndexMap<String, Value>>> {
        &self.inner.0
    }
}
