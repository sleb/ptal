# `config`

**Role:** loads and validates the user config file and resolves effective settings with their sources (`src/config.rs`). It depends only on `error` and `toml`: it never reads `std::env`, and never depends on `store`, `review`, `tui`, `cli` or ratatui. See [ARCHITECTURE.md](../../ARCHITECTURE.md) for the layering.

## Structure
- `Facts` carries the process environment the config layer may read (`PTAL_CONFIG`, `XDG_CONFIG_HOME`, `HOME`, `PTAL_ENTER`, `USER`, `PTAL_DATA_DIR`, `XDG_DATA_HOME`) as OS strings. The CLI builds it through an injected lookup; the module itself never calls `std::env`.
- `config_path(&Facts)` resolves `PTAL_CONFIG`, then `$XDG_CONFIG_HOME/ptal/config.toml`, then `$HOME/.config/ptal/config.toml`. Blank variables count as unset; no usable base means no path.
- `load(&Facts)` reads and validates the file into `LoadedConfig` (`path`, `exists`, `FileConfig`).
- `resolve(loaded, &Facts, Flags)` applies flag > environment > config file > default once into `Settings`; each setting is a `Sourced<T>` with its value and `Source` (`Flag`, `Env`, `File`, `Default`). The CLI resolves for the TUI and `ptal config`; data commands use `resolve_data_dir` for their store without validating unrelated overrides.
- `resolve_data_dir(loaded, &Facts)` resolves `PTAL_DATA_DIR` > config `data_dir` > `$XDG_DATA_HOME/ptal` > `$HOME/.local/share/ptal`, returning `Sourced<Option<PathBuf>>`; a blank or relative XDG value is ignored and no source yields `None` with source `Default`.
- `Settings::entries()` turns every setting into `Entry { key, value: Option<String>, source }` in stable order, which drives both renderings of `ptal config`; `None` prints as `null` and keeps output and tests from drifting from the settings.
- `Error::ConfigInvalid` carries the file path, an optional dotted key and the reason; `ResolveError` reports an invalid non-blank environment override.

## Invariants
- A missing file is not an error: defaults apply and `exists` is false. An empty file is valid.
- A present file is strict TOML: non-UTF-8, malformed syntax, unknown keys at any level and invalid values are all `ConfigInvalid`, naming the file and, where there is one, the dotted key.
- Any other read error (for example a directory or unreadable path) is `Error::Io` naming the path.
- The config path uses XDG on every supported platform, macOS included; Windows has no build. A relative `XDG_CONFIG_HOME` has no root and is ignored.
- A blank environment override counts as unset and falls through to the next source. A non-blank invalid override is an error; a flag wins even over an invalid environment value. A non-UTF-8 path fact is used as bytes; a non-UTF-8 `PTAL_ENTER` is an environment error.
- Config file values are exact: `enter = "save "` is invalid, while the `PTAL_ENTER` override trims outer whitespace. A relative `XDG_CONFIG_HOME` is ignored and falls through to `HOME`.
- `author` is a string trimmed to a non-blank name; blank or absent falls back to `$USER`, and with neither the effective value is `None` with source `Default`. Non-string `author` is `config_invalid` naming `author`.
- `data_dir` must be a non-empty string: an absolute path, or `~/...` expanded with `HOME` (an absolute `HOME`); empty, relative, bare `~` and `~user` are `config_invalid` naming `data_dir`, as is `~/...` without a usable `HOME`. `PTAL_DATA_DIR` and config `data_dir` keep OS-string paths where applicable; `PTAL_DATA_DIR` is not expanded.

## Contract
- `config_path`, `load` and `resolve` take only injected facts; nothing below `cli` reads the file or environment.
- `Settings` exposes the resolved path, whether the file existed, and each effective setting with its source. The CLI passes values from it as plain arguments; `store`, `review` and `tui` never read config.
- The settings today are `author` (config > `$USER` > `None`, TUI only), `data_dir` (`PTAL_DATA_DIR` > config > XDG/HOME > `None`; store gets the resolved path) and `enter` (`auto`, `save` or `newline`; `--enter` > `PTAL_ENTER` > file `enter` > `auto`). `Settings::entries()` is the one list behind `ptal config` JSON and text output.

## Tests
- Unit tests in `src/config.rs` pin path precedence and blank handling, missing and empty files, valid values, malformed TOML, non-UTF-8, unknown keys, invalid values and read errors.
- Resolver tests pin flag > environment > file > default with each source, blank environment fall-through, and invalid `PTAL_ENTER` as an environment error.
- Author tests pin config `author` (trimmed, blank falling back) > `$USER` > `None` with sources `file`, `env` and `default`, and non-string `author` as `config_invalid` naming the key.
- Data-dir tests pin `PTAL_DATA_DIR` > config `data_dir` > `XDG_DATA_HOME/ptal` > `HOME/.local/share/ptal`, blank/relative XDG handling, `~/x` expansion, `None` with source `default`, and `config_invalid` naming `data_dir` for empty, relative, bare `~`, `~user`, non-string and unexpandable `~/...` values; `resolve_data_dir` resolves without validating `PTAL_ENTER`.
- `Settings::entries()` tests pin the key, value and source for every source, including `null` when `author` or `data_dir` is unset.
- `tests/cli.rs` drives the built binary with `PTAL_CONFIG`: a broken config is `config_invalid` exit `1` from a CLI command, the TUI entry point and `ptal config`, while `--help`, `--version`, usage errors and `ptal skill` do not read it; invalid `PTAL_ENTER` is `usage` exit `2` before the terminal check; `ptal config` prints JSON off a TTY, takes no file argument, and works with no HOME or data dir; CLI writes ignore config `author` and still report `missing_author` without `--as`/`PTAL_AUTHOR`; a configured data dir is used with `PTAL_DATA_DIR` overridden.
- `tests/tui.rs` resolves config `author` and drives add, reply, resolve and reopen with it, checking attribution and the waiting marker; it also resolves config `data_dir` and sees a CLI write through TUI `load`.
