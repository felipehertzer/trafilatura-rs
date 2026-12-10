//! The settings file: `data/settings.cfg` for the defaults, a file of the caller's over it.
//!
//! The INI form the settings are written in: `[SECTION]` headers, `key = value` or `key: value`
//! lines, values continued on indented lines, `#` and `;` comments on lines of their own. Keys
//! are read without case. Every value is in `[DEFAULT]`, as the settings file has no other section.

use std::collections::{HashMap, HashSet};
use std::path::Path;

/// The settings the crate ships.
pub const DEFAULT_SETTINGS: &str = include_str!("../data/settings.cfg");

/// Settings, by key.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    values: HashMap<String, String>,
}

impl Default for Config {
    fn default() -> Config {
        let mut config = Config { values: HashMap::new() };
        config.read(DEFAULT_SETTINGS);
        config
    }
}

impl Config {
    /// No settings at all: each one read gives its default.
    pub fn empty() -> Config {
        Config { values: HashMap::new() }
    }

    /// The default settings with those of a file over them.
    pub fn from_file(path: impl AsRef<Path>) -> std::io::Result<Config> {
        let path = path.as_ref();
        if !path.is_file() {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "The given config file does not exist"));
        }
        let text = std::fs::read_to_string(path)?;
        let mut config = Config::default();
        config.read(text.strip_prefix('\u{feff}').unwrap_or(&text));
        Ok(config)
    }

    /// Whether a settings text can be read: each key in a section and once in it, each line a
    /// key and its value, a value's continuation (indented), a comment or empty; the problem
    /// otherwise, with its line.
    pub fn check(text: &str) -> Result<(), String> {
        let mut section: Option<String> = None;
        let mut keys: HashSet<String> = HashSet::new();
        let mut in_value = false;
        for (number, line) in text.lines().enumerate() {
            let number = number + 1;
            let stripped = line.trim();
            if stripped.is_empty() || stripped.starts_with('#') || stripped.starts_with(';') {
                continue;
            }
            if line.starts_with(char::is_whitespace) && in_value {
                continue;
            }
            if let Some(header) = stripped.strip_prefix('[') {
                let Some(name) = header.strip_suffix(']').filter(|name| !name.is_empty()) else {
                    return Err(format!("line {number}: not a section header: {stripped}"));
                };
                section = Some(name.to_owned());
                keys.clear();
                in_value = false;
                continue;
            }
            if section.is_none() {
                return Err(format!("line {number}: a setting before any section header: {stripped}"));
            }
            let Some(split) = stripped.find(['=', ':']) else {
                return Err(format!("line {number}: not a setting (key = value): {stripped}"));
            };
            let key = stripped[..split].trim().to_lowercase();
            if !keys.insert(key.clone()) {
                return Err(format!("line {number}: {key} set twice in [{}]", section.as_deref().unwrap_or_default()));
            }
            in_value = true;
        }
        Ok(())
    }

    /// The settings of `text` over these.
    pub fn read(&mut self, text: &str) {
        let mut current: Option<String> = None;
        for line in text.lines() {
            let stripped = line.trim();
            if stripped.is_empty() || stripped.starts_with('#') || stripped.starts_with(';') {
                // an empty line ends nothing in a value: the value's own lines are indented
                if stripped.is_empty()
                    && let Some(key) = &current
                {
                    let value = self.values.get_mut(key).expect("the key");
                    if !value.is_empty() {
                        value.push('\n');
                    }
                }
                continue;
            }
            if line.starts_with(char::is_whitespace)
                && let Some(key) = &current
            {
                let value = self.values.get_mut(key).expect("the key");
                if !value.is_empty() && !value.ends_with('\n') {
                    value.push('\n');
                }
                value.push_str(stripped);
                continue;
            }
            if stripped.starts_with('[') {
                current = None;
                continue;
            }
            let split = stripped.find(['=', ':']);
            let (key, value) = match split {
                Some(index) => (stripped[..index].trim(), stripped[index + 1..].trim()),
                None => (stripped, ""),
            };
            let key = key.to_lowercase();
            self.values.insert(key.clone(), value.to_owned());
            current = Some(key);
        }
        for value in self.values.values_mut() {
            *value = value.trim_end_matches('\n').to_owned();
        }
    }

    /// A value as written, or None.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(&key.to_lowercase()).map(String::as_str)
    }

    /// A value, or "".
    pub fn get_or_empty(&self, key: &str) -> &str {
        self.get(key).unwrap_or("")
    }

    /// A whole number.
    pub fn get_int(&self, key: &str) -> Option<i64> {
        self.get(key)?.trim().parse().ok()
    }

    /// A number.
    pub fn get_float(&self, key: &str) -> Option<f64> {
        self.get(key)?.trim().parse().ok()
    }

    /// A yes or no: 1, yes, true, on or 0, no, false, off.
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        match self.get(key)?.trim().to_lowercase().as_str() {
            "1" | "yes" | "true" | "on" => Some(true),
            "0" | "no" | "false" | "off" => Some(false),
            _ => None,
        }
    }

    /// A positive whole number, or None when the value is empty or not one.
    pub fn get_optional_int(&self, key: &str) -> Option<usize> {
        let value = self.get_or_empty(key).trim();
        (!value.is_empty() && value.chars().all(|ch| ch.is_ascii_digit())).then(|| value.parse().ok()).flatten()
    }

    /// Set a value.
    pub fn set(&mut self, key: &str, value: &str) {
        self.values.insert(key.to_lowercase(), value.to_owned());
    }
}

#[cfg(test)]
mod tests;
