//! User configuration: where the config file lives, what it contains, and
//! which source wins for each setting.
//!
//! This module never reads `std::env` directly; [`Facts`] carries the process
//! environment in from the CLI. It depends only on `error` and `toml`, never
//! on `store`, `review`, `tui`, `cli` or ratatui.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// Process environment facts the config layer may read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// `PTAL_CONFIG`: explicit config file path.
    pub ptal_config: Option<OsString>,
    /// `XDG_CONFIG_HOME`: base directory for the default config path.
    pub xdg_config_home: Option<OsString>,
    /// `HOME`: fallback base directory for the default config path.
    pub home: Option<OsString>,
    /// `PTAL_ENTER`: comment-box enter-key override.
    pub ptal_enter: Option<OsString>,
    /// `USER`: fallback for the TUI author when config `author` is unset.
    pub user: Option<OsString>,
    /// `PTAL_DATA_DIR`: explicit data directory override.
    pub ptal_data_dir: Option<OsString>,
    /// `XDG_DATA_HOME`: base directory for the default data dir.
    pub xdg_data_home: Option<OsString>,
}

impl Facts {
    /// Capture the config facts through an injected environment lookup.
    #[must_use]
    pub fn from_lookup(get: impl Fn(&str) -> Option<OsString>) -> Self {
        Self {
            ptal_config: get("PTAL_CONFIG"),
            xdg_config_home: get("XDG_CONFIG_HOME"),
            home: get("HOME"),
            ptal_enter: get("PTAL_ENTER"),
            user: get("USER"),
            ptal_data_dir: get("PTAL_DATA_DIR"),
            xdg_data_home: get("XDG_DATA_HOME"),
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
        match value {
            "auto" => Some(Self::Auto),
            "save" => Some(Self::Save),
            "newline" => Some(Self::Newline),
            _ => None,
        }
    }

    /// The setting's wire name: `auto`, `save` or `newline`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Save => "save",
            Self::Newline => "newline",
        }
    }
}

/// Where an effective setting came from, from highest precedence to lowest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A command-line flag.
    Flag,
    /// An environment variable.
    Env,
    /// The config file.
    File,
    /// The built-in default.
    Default,
}

impl Source {
    /// The source's stable lowercase name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Flag => "flag",
            Self::Env => "env",
            Self::File => "file",
            Self::Default => "default",
        }
    }
}

/// A setting's effective value together with the source that supplied it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sourced<T> {
    /// The effective value.
    pub value: T,
    /// Where the value came from.
    pub source: Source,
}

/// Command-line flags that override config settings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flags {
    /// `--enter`, if given.
    pub enter: Option<EnterSetting>,
}

/// Effective settings after applying flag > environment > file > default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The resolved config path, or `None` when no base directory is usable.
    pub path: Option<PathBuf>,
    /// Whether the file at `path` existed and was read.
    pub exists: bool,
    /// The TUI author name and its source; `None` when no author is set.
    pub author: Sourced<Option<String>>,
    /// The data directory and its source; `None` when no directory resolves.
    pub data_dir: Sourced<Option<PathBuf>>,
    /// The comment-box enter-key preference and its source.
    pub enter: Sourced<EnterSetting>,
}

/// One row of `ptal config`: a dotted key, its effective value and source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The dotted config key.
    pub key: &'static str,
    /// The effective value; `None` prints as `null`.
    pub value: Option<String>,
    /// Where the value came from.
    pub source: Source,
}

impl Settings {
    /// Every setting in stable display order.
    #[must_use]
    pub fn entries(&self) -> Vec<Entry> {
        vec![
            Entry {
                key: "author",
                value: self.author.value.clone(),
                source: self.author.source,
            },
            Entry {
                key: "data_dir",
                value: self
                    .data_dir
                    .value
                    .as_ref()
                    .map(|path| path.to_string_lossy().into_owned()),
                source: self.data_dir.source,
            },
            Entry {
                key: "enter",
                value: Some(self.enter.value.as_str().to_string()),
                source: self.enter.source,
            },
        ]
    }
}

/// An environment override that is present but invalid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// An environment variable's non-blank value failed validation.
    InvalidValue {
        /// The environment variable's name.
        key: &'static str,
        /// The rejected value.
        value: String,
        /// What was expected.
        expected: &'static str,
    },
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidValue {
                key,
                value,
                expected,
            } => write!(f, "invalid {key} {value:?}: expected {expected}"),
        }
    }
}

impl std::error::Error for ResolveError {}

/// Validated contents of the config file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileConfig {
    /// `author = "..."`, trimmed; blank counts as unset.
    pub author: Option<String>,
    /// `data_dir = "..."`, expanded and validated as absolute.
    pub data_dir: Option<PathBuf>,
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
        let xdg = Path::new(xdg);
        if xdg.has_root() {
            return Some(xdg.join("ptal").join("config.toml"));
        }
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
    let file = validate(&path, &table, facts)?;
    Ok(LoadedConfig {
        path: Some(path),
        exists: true,
        file,
    })
}

/// Resolve effective settings from a loaded config, process facts and flags.
///
/// Precedence is flag > environment > config file > default. Blank
/// environment overrides count as unset.
///
/// # Errors
/// [`ResolveError::InvalidValue`] when a non-blank environment override is
/// invalid.
pub fn resolve(
    loaded: LoadedConfig,
    facts: &Facts,
    flags: Flags,
) -> std::result::Result<Settings, ResolveError> {
    let data_dir = resolve_data_dir(&loaded, facts);
    let author = resolve_author(loaded.file.author, facts);
    let enter = if let Some(value) = flags.enter {
        Sourced {
            value,
            source: Source::Flag,
        }
    } else if let Some(raw) = non_blank(facts.ptal_enter.as_deref()) {
        let text = raw.to_str().ok_or_else(|| ResolveError::InvalidValue {
            key: "PTAL_ENTER",
            value: raw.to_string_lossy().into_owned(),
            expected: "auto, save or newline",
        })?;
        let value = text.trim();
        let parsed = EnterSetting::parse(value).ok_or_else(|| ResolveError::InvalidValue {
            key: "PTAL_ENTER",
            value: value.to_string(),
            expected: "auto, save or newline",
        })?;
        Sourced {
            value: parsed,
            source: Source::Env,
        }
    } else if let Some(value) = loaded.file.enter {
        Sourced {
            value,
            source: Source::File,
        }
    } else {
        Sourced {
            value: EnterSetting::Auto,
            source: Source::Default,
        }
    };
    Ok(Settings {
        path: loaded.path,
        exists: loaded.exists,
        author,
        data_dir,
        enter,
    })
}

/// Resolve only the data directory setting, without validating overrides
/// for other settings. Used by data commands after config file validation.
#[must_use]
pub fn resolve_data_dir(loaded: &LoadedConfig, facts: &Facts) -> Sourced<Option<PathBuf>> {
    if let Some(raw) = non_blank(facts.ptal_data_dir.as_deref()) {
        Sourced {
            value: Some(PathBuf::from(raw)),
            source: Source::Env,
        }
    } else if let Some(dir) = &loaded.file.data_dir {
        Sourced {
            value: Some(dir.clone()),
            source: Source::File,
        }
    } else if let Some(xdg) = non_blank(facts.xdg_data_home.as_deref()) {
        let xdg = Path::new(xdg);
        if xdg.has_root() {
            Sourced {
                value: Some(xdg.join("ptal")),
                source: Source::Default,
            }
        } else {
            default_data_dir(facts)
        }
    } else {
        default_data_dir(facts)
    }
}

fn default_data_dir(facts: &Facts) -> Sourced<Option<PathBuf>> {
    Sourced {
        value: non_blank(facts.home.as_deref())
            .map(|home| Path::new(home).join(".local").join("share").join("ptal")),
        source: Source::Default,
    }
}

fn resolve_author(file_author: Option<String>, facts: &Facts) -> Sourced<Option<String>> {
    if let Some(author) = file_author {
        return Sourced {
            value: Some(author),
            source: Source::File,
        };
    }
    if let Some(user) = facts
        .user
        .as_deref()
        .and_then(OsStr::to_str)
        .map(str::trim)
        .filter(|user| !user.is_empty())
    {
        return Sourced {
            value: Some(user.to_string()),
            source: Source::Env,
        };
    }
    Sourced {
        value: None,
        source: Source::Default,
    }
}

fn validate(path: &Path, table: &toml::Table, facts: &Facts) -> Result<FileConfig> {
    for key in table.keys() {
        if !matches!(key.as_str(), "author" | "data_dir" | "enter") {
            return Err(config_invalid(
                path,
                Some(key.clone()),
                "unknown key".to_string(),
            ));
        }
    }
    let author = match table.get("author") {
        None => None,
        Some(toml::Value::String(value)) => {
            let value = value.trim();
            (!value.is_empty()).then(|| value.to_string())
        }
        Some(_) => {
            return Err(config_invalid(
                path,
                Some("author".to_string()),
                "expected a string".to_string(),
            ));
        }
    };
    let data_dir = match table.get("data_dir") {
        None => None,
        Some(toml::Value::String(value)) => Some(parse_data_dir(path, value, facts)?),
        Some(_) => {
            return Err(config_invalid(
                path,
                Some("data_dir".to_string()),
                "expected a string".to_string(),
            ));
        }
    };
    let enter = match table.get("enter") {
        None => None,
        Some(toml::Value::String(value)) => Some(EnterSetting::parse(value).ok_or_else(|| {
            config_invalid(
                path,
                Some("enter".to_string()),
                format!("expected exactly auto, save or newline, got {value:?}"),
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
    Ok(FileConfig {
        author,
        data_dir,
        enter,
    })
}

fn parse_data_dir(config_path: &Path, raw: &str, facts: &Facts) -> Result<PathBuf> {
    let invalid = |reason: &str| {
        config_invalid(
            config_path,
            Some("data_dir".to_string()),
            reason.to_string(),
        )
    };
    if raw.is_empty() {
        return Err(invalid("path must not be empty"));
    }
    if raw == "~" {
        return Err(invalid("bare ~ is not allowed; use ~/... with HOME"));
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        let home = non_blank(facts.home.as_deref())
            .ok_or_else(|| invalid("cannot expand ~/... without HOME"))?;
        let home = Path::new(home);
        if !home.has_root() {
            return Err(invalid("cannot expand ~/... with a relative HOME"));
        }
        return Ok(home.join(rest));
    }
    if raw.starts_with('~') {
        return Err(invalid(
            "only a leading ~/ is expanded; ~user is not allowed",
        ));
    }
    let path = Path::new(raw);
    if !path.has_root() {
        return Err(invalid("path must be absolute or start with ~/"));
    }
    Ok(path.to_path_buf())
}

/// A non-empty value with non-whitespace content. Every non-UTF-8 OS string
/// contains bytes outside UTF-8 whitespace, so it is never blank.
fn non_blank(value: Option<&OsStr>) -> Option<&OsStr> {
    value.filter(|v| match v.to_str() {
        Some(text) => !text.trim().is_empty(),
        None => !v.is_empty(),
    })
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
        let map: HashMap<_, _> = vars
            .iter()
            .map(|(key, value)| ((*key).to_string(), OsString::from(value)))
            .collect();
        Facts::from_lookup(|key| map.get(key).cloned())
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

    #[cfg(unix)]
    #[test]
    fn non_utf8_config_paths_are_used_and_non_utf8_enter_is_an_error() {
        use std::os::unix::ffi::OsStringExt;

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp
            .path()
            .join(OsString::from_vec(vec![b'c', b'o', b'n', b'f', 0xff]));
        fs::write(&path, "enter = \"save\"\n").unwrap();
        let path_facts = Facts {
            ptal_config: Some(path.clone().into_os_string()),
            ..Facts::default()
        };
        assert_eq!(config_path(&path_facts), Some(path.clone()));
        let loaded_file = load(&path_facts).unwrap();
        assert_eq!(loaded_file.path, Some(path));
        assert!(loaded_file.exists);
        assert_eq!(loaded_file.file.enter, Some(EnterSetting::Save));

        let spaced_path = OsString::from_vec(vec![b' ', 0xff]);
        let spaced_facts = Facts {
            ptal_config: Some(spaced_path.clone()),
            ..Facts::default()
        };
        assert_eq!(
            config_path(&spaced_facts),
            Some(PathBuf::from(spaced_path)),
            "a non-UTF-8 value has non-whitespace bytes and is not blank"
        );

        let enter_facts = Facts {
            ptal_enter: Some(OsString::from_vec(vec![b's', 0xff])),
            ..Facts::default()
        };
        let err = resolve(loaded(None), &enter_facts, Flags::default()).unwrap_err();
        assert!(matches!(
            err,
            ResolveError::InvalidValue {
                key: "PTAL_ENTER",
                ..
            }
        ));
    }

    #[test]
    fn a_relative_xdg_config_home_is_ignored() {
        assert_eq!(
            config_path(&facts(&[("XDG_CONFIG_HOME", ".cfg"), ("HOME", "/h")])),
            Some(PathBuf::from("/h/.config/ptal/config.toml"))
        );
        assert_eq!(config_path(&facts(&[("XDG_CONFIG_HOME", ".cfg")])), None);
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
    fn file_enter_is_strict_while_env_enter_is_trimmed() {
        let (_tmp, path, facts) = write_config(b"enter = \"save \"\n");
        let err = load(&facts).unwrap_err();
        let (err_path, key, reason) = invalid(err);
        assert_eq!(err_path, path);
        assert_eq!(key.as_deref(), Some("enter"));
        assert!(reason.contains("exactly"), "{reason}");

        let settings = resolve(
            loaded(None),
            &facts_with_enter(Some(" save ")),
            Flags::default(),
        )
        .unwrap();
        assert_eq!(
            settings.enter,
            Sourced {
                value: EnterSetting::Save,
                source: Source::Env,
            }
        );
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

    fn loaded(enter: Option<EnterSetting>) -> LoadedConfig {
        loaded_with(None, None, enter)
    }

    fn loaded_with(
        author: Option<&str>,
        data_dir: Option<&str>,
        enter: Option<EnterSetting>,
    ) -> LoadedConfig {
        LoadedConfig {
            path: Some(PathBuf::from("/x/config.toml")),
            exists: true,
            file: FileConfig {
                author: author.map(str::to_string),
                data_dir: data_dir.map(PathBuf::from),
                enter,
            },
        }
    }

    fn facts_with_enter(value: Option<&str>) -> Facts {
        Facts::from_lookup(|key| match key {
            "PTAL_ENTER" => value.map(OsString::from),
            _ => None,
        })
    }

    #[test]
    fn data_dir_precedence_is_env_then_config_then_xdg_then_home() {
        let loaded = loaded_with(None, Some("/cfg/data"), None);
        let cases = [
            (
                facts(&[
                    ("PTAL_DATA_DIR", "/env/data"),
                    ("XDG_DATA_HOME", "/x"),
                    ("HOME", "/h"),
                ]),
                Sourced {
                    value: Some(PathBuf::from("/env/data")),
                    source: Source::Env,
                },
            ),
            (
                facts(&[
                    ("PTAL_DATA_DIR", ""),
                    ("XDG_DATA_HOME", "/x"),
                    ("HOME", "/h"),
                ]),
                Sourced {
                    value: Some(PathBuf::from("/cfg/data")),
                    source: Source::File,
                },
            ),
        ];
        for (facts, expected) in cases {
            let settings = resolve(loaded.clone(), &facts, Flags::default()).unwrap();
            assert_eq!(settings.data_dir, expected);
        }

        let no_file = loaded_with(None, None, None);
        let xdg = facts(&[("XDG_DATA_HOME", "/x"), ("HOME", "/h")]);
        assert_eq!(
            resolve(no_file.clone(), &xdg, Flags::default())
                .unwrap()
                .data_dir,
            Sourced {
                value: Some(PathBuf::from("/x/ptal")),
                source: Source::Default,
            }
        );
        let home = facts(&[
            ("PTAL_DATA_DIR", " "),
            ("XDG_DATA_HOME", ""),
            ("HOME", "/h"),
        ]);
        assert_eq!(
            resolve(no_file.clone(), &home, Flags::default())
                .unwrap()
                .data_dir,
            Sourced {
                value: Some(PathBuf::from("/h/.local/share/ptal")),
                source: Source::Default,
            }
        );
        let relative_xdg = facts(&[("XDG_DATA_HOME", ".x"), ("HOME", "/h")]);
        assert_eq!(
            resolve(no_file.clone(), &relative_xdg, Flags::default())
                .unwrap()
                .data_dir,
            Sourced {
                value: Some(PathBuf::from("/h/.local/share/ptal")),
                source: Source::Default,
            }
        );
        assert_eq!(
            resolve(no_file, &facts(&[]), Flags::default())
                .unwrap()
                .data_dir,
            Sourced {
                value: None,
                source: Source::Default,
            }
        );
    }

    #[test]
    fn config_data_dir_expands_tilde_and_rejects_bad_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");

        fs::write(&path, "data_dir = \"/var/lib/ptal\"\n").unwrap();
        let env = facts(&[("PTAL_CONFIG", path.to_str().unwrap())]);
        let loaded = load(&env).unwrap();
        assert_eq!(loaded.file.data_dir, Some(PathBuf::from("/var/lib/ptal")));

        fs::write(&path, "data_dir = \"~/reviews\"\n").unwrap();
        let env = facts(&[("PTAL_CONFIG", path.to_str().unwrap()), ("HOME", "/home/u")]);
        let loaded = load(&env).unwrap();
        assert_eq!(loaded.file.data_dir, Some(PathBuf::from("/home/u/reviews")));
        let settings = resolve(loaded, &env, Flags::default()).unwrap();
        assert_eq!(
            settings.data_dir,
            Sourced {
                value: Some(PathBuf::from("/home/u/reviews")),
                source: Source::File,
            }
        );

        for content in [
            "data_dir = \"\"\n",
            "data_dir = \"relative\"\n",
            "data_dir = \"~\"\n",
            "data_dir = \"~user/x\"\n",
            "data_dir = 1\n",
        ] {
            fs::write(&path, content).unwrap();
            let env = facts(&[("PTAL_CONFIG", path.to_str().unwrap()), ("HOME", "/home/u")]);
            let err = load(&env).unwrap_err();
            let (err_path, key, _reason) = invalid(err);
            assert_eq!(err_path, path);
            assert_eq!(key.as_deref(), Some("data_dir"), "{content:?}");
        }

        fs::write(&path, "data_dir = \"~/reviews\"\n").unwrap();
        let no_home = facts(&[("PTAL_CONFIG", path.to_str().unwrap())]);
        let err = load(&no_home).unwrap_err();
        let (_, key, _) = invalid(err);
        assert_eq!(key.as_deref(), Some("data_dir"));
    }

    #[test]
    fn resolve_data_dir_reads_the_file_setting_without_resolving_other_settings() {
        let loaded = loaded_with(None, Some("/cfg/data"), None);
        assert_eq!(
            resolve_data_dir(&loaded, &facts(&[])),
            Sourced {
                value: Some(PathBuf::from("/cfg/data")),
                source: Source::File,
            }
        );
    }

    #[test]
    fn author_resolves_config_then_user_then_none_with_sources() {
        let no_user = Facts::default();
        let with_user = facts(&[("USER", " bob ")]);

        let settings = resolve(
            loaded_with(Some("Alice"), None, None),
            &with_user,
            Flags::default(),
        )
        .unwrap();
        assert_eq!(
            settings.author,
            Sourced {
                value: Some("Alice".into()),
                source: Source::File,
            }
        );

        let settings =
            resolve(loaded_with(None, None, None), &with_user, Flags::default()).unwrap();
        assert_eq!(
            settings.author,
            Sourced {
                value: Some("bob".into()),
                source: Source::Env,
            }
        );

        for blank in [&no_user, &facts(&[("USER", "   ")])] {
            let settings = resolve(loaded_with(None, None, None), blank, Flags::default()).unwrap();
            assert_eq!(
                settings.author,
                Sourced {
                    value: None,
                    source: Source::Default,
                }
            );
        }
    }

    #[test]
    fn config_author_is_trimmed_and_blank_falls_back_to_user() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        fs::write(&path, "author = \"  Alice  \"\n").unwrap();
        let env = facts(&[("PTAL_CONFIG", path.to_str().unwrap()), ("USER", "bob")]);
        let loaded = load(&env).unwrap();
        assert_eq!(loaded.file.author.as_deref(), Some("Alice"));
        let settings = resolve(loaded, &env, Flags::default()).unwrap();
        assert_eq!(
            settings.author,
            Sourced {
                value: Some("Alice".into()),
                source: Source::File,
            }
        );

        fs::write(&path, "author = \"   \"\n").unwrap();
        let env = facts(&[("PTAL_CONFIG", path.to_str().unwrap()), ("USER", "bob")]);
        let settings = resolve(load(&env).unwrap(), &env, Flags::default()).unwrap();
        assert_eq!(
            settings.author,
            Sourced {
                value: Some("bob".into()),
                source: Source::Env,
            }
        );
    }

    #[test]
    fn a_non_string_author_is_config_invalid_naming_the_key() {
        let (_tmp, path, facts) = write_config(b"author = 1\n");
        let err = load(&facts).unwrap_err();
        let (err_path, key, _reason) = invalid(err);
        assert_eq!(err_path, path);
        assert_eq!(key.as_deref(), Some("author"));
    }

    #[test]
    fn enter_defaults_to_auto_with_default_source() {
        let settings = resolve(loaded(None), &facts_with_enter(None), Flags::default()).unwrap();

        assert_eq!(
            settings.enter,
            Sourced {
                value: EnterSetting::Auto,
                source: Source::Default,
            }
        );
    }

    #[test]
    fn enter_respects_flag_env_file_default_and_records_the_source() {
        let flag = Some(EnterSetting::Newline);
        let env = Some("save");
        let file = Some(EnterSetting::Auto);

        let cases = [
            (
                loaded(file),
                facts_with_enter(env),
                Flags { enter: flag },
                Sourced {
                    value: EnterSetting::Newline,
                    source: Source::Flag,
                },
            ),
            (
                loaded(file),
                facts_with_enter(env),
                Flags::default(),
                Sourced {
                    value: EnterSetting::Save,
                    source: Source::Env,
                },
            ),
            (
                loaded(file),
                facts_with_enter(None),
                Flags::default(),
                Sourced {
                    value: EnterSetting::Auto,
                    source: Source::File,
                },
            ),
            (
                loaded(None),
                facts_with_enter(None),
                Flags::default(),
                Sourced {
                    value: EnterSetting::Auto,
                    source: Source::Default,
                },
            ),
        ];
        for (loaded, facts, flags, expected) in cases {
            let settings = resolve(loaded, &facts, flags).unwrap();
            assert_eq!(settings.enter, expected);
        }
    }

    #[test]
    fn a_blank_ptal_enter_falls_through_to_the_file_and_flag_wins_over_bad_env() {
        for blank in ["", "   "] {
            let settings = resolve(
                loaded(Some(EnterSetting::Save)),
                &facts_with_enter(Some(blank)),
                Flags::default(),
            )
            .unwrap();
            assert_eq!(settings.enter.source, Source::File, "{blank:?}");
            assert_eq!(settings.enter.value, EnterSetting::Save, "{blank:?}");
        }

        let settings = resolve(
            loaded(Some(EnterSetting::Auto)),
            &facts_with_enter(Some("bogus")),
            Flags {
                enter: Some(EnterSetting::Save),
            },
        )
        .unwrap();
        assert_eq!(
            settings.enter,
            Sourced {
                value: EnterSetting::Save,
                source: Source::Flag,
            }
        );
    }

    #[test]
    fn an_invalid_ptal_enter_is_an_env_error() {
        let error = resolve(
            loaded(None),
            &facts_with_enter(Some(" bogus ")),
            Flags::default(),
        )
        .unwrap_err();

        assert!(matches!(
            error,
            ResolveError::InvalidValue {
                key: "PTAL_ENTER",
                ..
            }
        ));
        let message = error.to_string();
        for needle in ["PTAL_ENTER", "bogus", "auto", "save", "newline"] {
            assert!(message.contains(needle), "{needle}: {message}");
        }
    }

    #[test]
    fn resolve_keeps_the_loaded_path_and_existence() {
        let settings = resolve(
            loaded(Some(EnterSetting::Save)),
            &facts(&[]),
            Flags::default(),
        )
        .unwrap();

        assert_eq!(settings.path, Some(PathBuf::from("/x/config.toml")));
        assert!(settings.exists);
        assert_eq!(settings.enter.source, Source::File);
        assert_eq!(settings.enter.value, EnterSetting::Save);
    }

    #[test]
    fn enter_setting_wire_names_and_sources() {
        assert_eq!(EnterSetting::Auto.as_str(), "auto");
        assert_eq!(EnterSetting::Save.as_str(), "save");
        assert_eq!(EnterSetting::Newline.as_str(), "newline");
        assert_eq!(Source::Flag.as_str(), "flag");
        assert_eq!(Source::Env.as_str(), "env");
        assert_eq!(Source::File.as_str(), "file");
        assert_eq!(Source::Default.as_str(), "default");
    }

    #[test]
    fn settings_entries_list_every_setting_with_its_value_and_source() {
        let defaults = resolve(loaded(None), &facts_with_enter(None), Flags::default()).unwrap();
        assert_eq!(
            defaults.entries(),
            [
                Entry {
                    key: "author",
                    value: None,
                    source: Source::Default,
                },
                Entry {
                    key: "data_dir",
                    value: None,
                    source: Source::Default,
                },
                Entry {
                    key: "enter",
                    value: Some("auto".into()),
                    source: Source::Default,
                },
            ]
        );

        let file = resolve(
            loaded(Some(EnterSetting::Save)),
            &facts_with_enter(None),
            Flags::default(),
        )
        .unwrap();
        assert_eq!(
            file.entries(),
            [
                Entry {
                    key: "author",
                    value: None,
                    source: Source::Default,
                },
                Entry {
                    key: "data_dir",
                    value: None,
                    source: Source::Default,
                },
                Entry {
                    key: "enter",
                    value: Some("save".into()),
                    source: Source::File,
                },
            ]
        );

        let env = resolve(
            loaded(Some(EnterSetting::Save)),
            &facts_with_enter(Some("newline")),
            Flags::default(),
        )
        .unwrap();
        assert_eq!(
            env.entries(),
            [
                Entry {
                    key: "author",
                    value: None,
                    source: Source::Default,
                },
                Entry {
                    key: "data_dir",
                    value: None,
                    source: Source::Default,
                },
                Entry {
                    key: "enter",
                    value: Some("newline".into()),
                    source: Source::Env,
                },
            ]
        );

        let flag = resolve(
            loaded(Some(EnterSetting::Auto)),
            &facts_with_enter(Some("newline")),
            Flags {
                enter: Some(EnterSetting::Save),
            },
        )
        .unwrap();
        assert_eq!(
            flag.entries(),
            [
                Entry {
                    key: "author",
                    value: None,
                    source: Source::Default,
                },
                Entry {
                    key: "data_dir",
                    value: None,
                    source: Source::Default,
                },
                Entry {
                    key: "enter",
                    value: Some("save".into()),
                    source: Source::Flag,
                },
            ]
        );

        let dir = resolve(
            loaded_with(Some("Alice"), Some("/cfg/data"), None),
            &facts(&[("PTAL_DATA_DIR", "/env/data")]),
            Flags::default(),
        )
        .unwrap();
        assert_eq!(
            dir.entries(),
            [
                Entry {
                    key: "author",
                    value: Some("Alice".into()),
                    source: Source::File,
                },
                Entry {
                    key: "data_dir",
                    value: Some("/env/data".into()),
                    source: Source::Env,
                },
                Entry {
                    key: "enter",
                    value: Some("auto".into()),
                    source: Source::Default,
                },
            ]
        );
    }
}
