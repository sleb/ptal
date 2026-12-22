//! User configuration: where the config file lives, what it contains, and
//! which source wins for each setting.
//!
//! This module never reads `std::env` directly; [`Facts`] carries the process
//! environment in from the CLI. It depends only on `error`, `serde` and
//! `toml`, never on `store`, `review`, `tui`, `cli` or ratatui.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// Process environment facts the config layer may read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// `PTAL_CONFIG`: explicit config file path.
    pub ptal_config: Option<String>,
    /// `XDG_CONFIG_HOME`: base directory for the default config path.
    pub xdg_config_home: Option<String>,
    /// `HOME`: fallback base directory for the default config path.
    pub home: Option<String>,
}

impl Facts {
    /// Capture the config facts through an injected environment lookup.
    #[must_use]
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        Self {
            ptal_config: get("PTAL_CONFIG"),
            xdg_config_home: get("XDG_CONFIG_HOME"),
            home: get("HOME"),
        }
    }
}

/// The comment-box enter-key preference from the config or an override.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnterSetting {
    /// Let ptal detect the terminal's keyboard support.
    Auto,
    /// Always use enhanced keys.
    Save,
    /// Always use legacy keys.
    Newline,
}

impl EnterSetting {
    fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "auto" => Some(Self::Auto),
            "save" => Some(Self::Save),
            "newline" => Some(Self::Newline),
            _ => None,
        }
    }
}

/// Validated contents of the config file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileConfig {
    /// `enter = "auto" | "save" | "newline"`, if present.
    pub enter: Option<EnterSetting>,
}

/// The config file that was looked for, whether it existed, and its contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedConfig {
    /// The resolved config path, or `None` when no base directory is usable.
    pub path: Option<PathBuf>,
    /// Whether the file at `path` existed and was read.
    pub exists: bool,
    /// Defaults plus whatever the file set.
    pub file: FileConfig,
}

/// Resolve the config file path from process facts.
///
/// `PTAL_CONFIG`, then `$XDG_CONFIG_HOME/ptal/config.toml`, then
/// `$HOME/.config/ptal/config.toml`. Blank variables count as unset.
#[must_use]
pub fn config_path(facts: &Facts) -> Option<PathBuf> {
    if let Some(path) = non_blank(facts.ptal_config.as_deref()) {
        return Some(PathBuf::from(path));
    }
    if let Some(xdg) = non_blank(facts.xdg_config_home.as_deref()) {
        return Some(Path::new(xdg).join("ptal").join("config.toml"));
    }
    non_blank(facts.home.as_deref()).map(|home| {
        Path::new(home)
            .join(".config")
            .join("ptal")
            .join("config.toml")
    })
}

/// Load and validate the config file named by `facts`.
///
/// A missing file is not an error: defaults apply and `exists` is false.
///
/// # Errors
/// [`crate::Error::ConfigInvalid`] for non-UTF-8 or malformed TOML, unknown
/// keys, or invalid values; [`crate::Error::Io`] for any other read error.
pub fn load(facts: &Facts) -> Result<LoadedConfig> {
    let Some(path) = config_path(facts) else {
        return Ok(LoadedConfig {
            path: None,
            exists: false,
            file: FileConfig::default(),
        });
    };
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            return Ok(LoadedConfig {
                path: Some(path),
                exists: false,
                file: FileConfig::default(),
            });
        }
        Err(source) => return Err(Error::Io { path, source }),
    };
    let text = String::from_utf8(bytes)
        .map_err(|_| config_invalid(&path, None, "file is not valid UTF-8".to_string()))?;
    let table: toml::Table = text
        .parse()
        .map_err(|error: toml::de::Error| config_invalid(&path, None, error.to_string()))?;
    let file = validate(&path, &table)?;
    Ok(LoadedConfig {
        path: Some(path),
        exists: true,
        file,
    })
}

fn validate(path: &Path, table: &toml::Table) -> Result<FileConfig> {
    for key in table.keys() {
        if key != "enter" {
            return Err(config_invalid(
                path,
                Some(key.clone()),
                "unknown key".to_string(),
            ));
        }
    }
    let enter = match table.get("enter") {
        None => None,
        Some(toml::Value::String(value)) => Some(EnterSetting::parse(value).ok_or_else(|| {
            config_invalid(
                path,
                Some("enter".to_string()),
                format!("expected auto, save or newline, got {value:?}"),
            )
        })?),
        Some(_) => {
            return Err(config_invalid(
                path,
                Some("enter".to_string()),
                "expected a string: auto, save or newline".to_string(),
            ));
        }
    };
    Ok(FileConfig { enter })
}

fn non_blank(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.trim().is_empty())
}

fn config_invalid(path: &Path, key: Option<String>, reason: String) -> Error {
    Error::ConfigInvalid {
        path: path.to_path_buf(),
        key,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use std::collections::HashMap;
    use std::fs;
    use tempfile::TempDir;

    fn facts(vars: &[(&str, &str)]) -> Facts {
        let map: HashMap<_, _> = vars.iter().copied().collect();
        Facts::from_lookup(|key| map.get(key).map(|value| (*value).to_string()))
    }

    fn write_config(content: &[u8]) -> (TempDir, PathBuf, Facts) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        fs::write(&path, content).unwrap();
        let facts = facts(&[("PTAL_CONFIG", path.to_str().unwrap())]);
        (tmp, path, facts)
    }

    fn invalid(err: Error) -> (PathBuf, Option<String>, String) {
        match err {
            Error::ConfigInvalid { path, key, reason } => (path, key, reason),
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    #[test]
    fn config_path_prefers_ptal_config() {
        let facts = facts(&[
            ("PTAL_CONFIG", "/p/custom.toml"),
            ("XDG_CONFIG_HOME", "/x"),
            ("HOME", "/h"),
        ]);
        assert_eq!(config_path(&facts), Some(PathBuf::from("/p/custom.toml")));
    }

    #[test]
    fn config_path_falls_back_to_xdg_then_home() {
        assert_eq!(
            config_path(&facts(&[("XDG_CONFIG_HOME", "/x"), ("HOME", "/h")])),
            Some(PathBuf::from("/x/ptal/config.toml"))
        );
        assert_eq!(
            config_path(&facts(&[("HOME", "/h")])),
            Some(PathBuf::from("/h/.config/ptal/config.toml"))
        );
    }

    #[test]
    fn config_path_treats_blank_vars_as_unset_and_needs_a_base() {
        let blank = facts(&[
            ("PTAL_CONFIG", "  "),
            ("XDG_CONFIG_HOME", ""),
            ("HOME", "/h"),
        ]);
        assert_eq!(
            config_path(&blank),
            Some(PathBuf::from("/h/.config/ptal/config.toml"))
        );
        assert_eq!(config_path(&facts(&[])), None);
        assert_eq!(
            config_path(&facts(&[
                ("PTAL_CONFIG", ""),
                ("XDG_CONFIG_HOME", " "),
                ("HOME", "")
            ])),
            None
        );
    }

    #[test]
    fn no_config_path_means_defaults_and_no_file() {
        let loaded = load(&facts(&[])).unwrap();
        assert_eq!(loaded.path, None);
        assert!(!loaded.exists);
        assert_eq!(loaded.file, FileConfig::default());
    }

    #[test]
    fn a_missing_file_is_defaults_and_exists_false() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("missing.toml");
        let facts = facts(&[("PTAL_CONFIG", path.to_str().unwrap())]);

        let loaded = load(&facts).unwrap();

        assert_eq!(loaded.path, Some(path));
        assert!(!loaded.exists);
        assert_eq!(loaded.file, FileConfig::default());
    }

    #[test]
    fn an_empty_file_is_valid() {
        let (_tmp, path, facts) = write_config(b"");

        let loaded = load(&facts).unwrap();

        assert_eq!(loaded.path, Some(path));
        assert!(loaded.exists);
        assert_eq!(loaded.file, FileConfig::default());
    }

    #[test]
    fn enter_accepts_auto_save_and_newline() {
        for (raw, expected) in [
            ("auto", EnterSetting::Auto),
            ("save", EnterSetting::Save),
            ("newline", EnterSetting::Newline),
        ] {
            let (_tmp, _path, facts) = write_config(format!("enter = \"{raw}\"\n").as_bytes());
            let loaded = load(&facts).unwrap();
            assert_eq!(loaded.file.enter, Some(expected), "{raw}");
        }
    }

    #[test]
    fn malformed_toml_is_config_invalid_naming_the_file() {
        let (_tmp, path, facts) = write_config(b"enter = [\n");

        let err = load(&facts).unwrap_err();
        let (err_path, key, _reason) = invalid(err);
        assert_eq!(err_path, path);
        assert_eq!(key, None);
    }

    #[test]
    fn non_utf8_is_config_invalid_naming_the_file() {
        let (_tmp, path, facts) = write_config(&[0xff, 0xfe]);

        let err = load(&facts).unwrap_err();
        let (err_path, key, reason) = invalid(err);
        assert_eq!(err_path, path);
        assert_eq!(key, None);
        assert!(reason.to_lowercase().contains("utf-8"), "{reason}");
    }

    #[test]
    fn unknown_keys_are_config_invalid_naming_file_and_key() {
        for content in [b"bogus = 1\n".as_slice(), b"[bogus]\nx = 1\n".as_slice()] {
            let (_tmp, path, facts) = write_config(content);
            let err = load(&facts).unwrap_err();
            let text = err.to_string();
            assert!(text.contains(path.to_str().unwrap()), "{text}");
            assert!(text.contains("bogus"), "{text}");
            let (err_path, key, _reason) = invalid(err);
            assert_eq!(err_path, path);
            assert_eq!(key.as_deref(), Some("bogus"));
        }
    }

    #[test]
    fn invalid_enter_values_are_config_invalid_naming_file_and_key() {
        for content in [b"enter = \"bogus\"\n".as_slice(), b"enter = 1\n".as_slice()] {
            let (_tmp, path, facts) = write_config(content);
            let err = load(&facts).unwrap_err();
            let text = err.to_string();
            assert!(text.contains(path.to_str().unwrap()), "{text}");
            assert!(text.contains("enter"), "{text}");
            let (err_path, key, _reason) = invalid(err);
            assert_eq!(err_path, path);
            assert_eq!(key.as_deref(), Some("enter"));
        }
    }

    #[test]
    fn a_directory_at_the_config_path_is_an_io_error() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("config.toml");
        fs::create_dir(&dir).unwrap();
        let facts = facts(&[("PTAL_CONFIG", dir.to_str().unwrap())]);

        match load(&facts) {
            Err(Error::Io { path, .. }) => assert_eq!(path, dir),
            other => panic!("expected Io, got {other:?}"),
        }
    }
}
