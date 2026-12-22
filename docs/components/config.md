# `config`

**Role:** loads and validates the user config file (`src/config.rs`). It depends only on `error`, `serde` and `toml`: it never reads `std::env`, and never depends on `store`, `review`, `tui`, `cli` or ratatui. See [ARCHITECTURE.md](../../ARCHITECTURE.md) for the layering.

## Structure
- `Facts` carries the process environment the config layer may read (`PTAL_CONFIG`, `XDG_CONFIG_HOME`, `HOME`). The CLI builds it through an injected lookup; the module itself never calls `std::env`.
- `config_path(&Facts)` resolves `PTAL_CONFIG`, then `$XDG_CONFIG_HOME/ptal/config.toml`, then `$HOME/.config/ptal/config.toml`. Blank variables count as unset; no usable base means no path.
- `load(&Facts)` reads and validates the file into `LoadedConfig` (`path`, `exists`, `FileConfig`).
- `Error::ConfigInvalid` carries the file path, an optional dotted key and the reason.

## Invariants
- A missing file is not an error: defaults apply and `exists` is false. An empty file is valid.
- A present file is strict TOML: non-UTF-8, malformed syntax, unknown keys at any level and invalid values are all `ConfigInvalid`, naming the file and, where there is one, the dotted key.
- Any other read error (for example a directory or unreadable path) is `Error::Io` naming the path.
- The config path uses XDG on every platform, macOS included.

## Contract
- `config_path` and `load` take only injected facts and `std::fs`; nothing below `cli` reads the file or environment.
- `LoadedConfig` exposes the resolved path, whether the file existed and the validated file values with defaults applied for absent keys.

## Tests
- Unit tests in `src/config.rs` pin path precedence and blank handling, missing and empty files, valid values, malformed TOML, non-UTF-8, unknown keys, invalid values and read errors.
- `tests/cli.rs` drives the built binary with `PTAL_CONFIG`: a broken config is `config_invalid` exit `1` from a CLI command and from the TUI entry point, while `--help`, `--version`, usage errors and `ptal skill` do not read it.
