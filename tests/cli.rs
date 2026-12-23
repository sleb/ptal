//! The real process contract: streams, exit status, and env handling, driven
//! through the built `ptal` binary. Rendering details are covered in-process
//! in `src/cli.rs`.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

struct Sandbox {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    file: PathBuf,
    config: PathBuf,
}

fn sandbox(content: &str) -> Sandbox {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("plan.md");
    fs::write(&file, content).unwrap();
    let data = tmp.path().join("data");
    let config = tmp.path().join("config.toml");
    Sandbox {
        _tmp: tmp,
        data,
        file,
        config,
    }
}

impl Sandbox {
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ptal"));
        cmd.args(args)
            .env("PTAL_DATA_DIR", &self.data)
            .env("PTAL_CONFIG", &self.config)
            .env_remove("PTAL_AUTHOR")
            .env_remove("PTAL_ENTER")
            .env_remove("NO_COLOR")
            .env_remove("USER");
        cmd
    }

    /// Run with `FILE` replaced by the sandbox file.
    fn run(&self, args: &[&str]) -> Output {
        let file = self.file.to_str().unwrap();
        let args: Vec<&str> = args
            .iter()
            .map(|a| if *a == "FILE" { file } else { a })
            .collect();
        self.command(&args).output().unwrap()
    }

    fn run_json(&self, args: &[&str]) -> serde_json::Value {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        assert_eq!(stderr(&out), "", "{args:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

fn assert_failure(out: &Output, exit: i32, code: &str) {
    assert_eq!(out.status.code(), Some(exit), "{}", stderr(out));
    assert!(out.stdout.is_empty(), "stdout: {:?}", out.stdout);
    let err = stderr(out);
    assert_eq!(err.lines().count(), 1, "{err:?}");
    let json: serde_json::Value = serde_json::from_str(&err).unwrap();
    assert_eq!(json["error"]["code"], code, "{err}");
}

#[test]
fn add_comments_resolve_round_trip_through_the_binary() {
    let sb = sandbox("one\ntwo\nthree\n");

    let added = sb.run_json(&["add", "FILE", "--lines", "2-3", "Why?", "--as", "scott"]);
    assert_eq!(added["thread"]["id"], "c1");

    let open = sb.run_json(&["comments", "FILE"]);
    assert_eq!(open["threads"][0]["state"], "current");

    let resolved = sb.run_json(&["resolve", "FILE", "c1", "--as", "claude", "--note", "Fixed"]);
    assert_eq!(resolved["thread"]["status"], "resolved");

    let open = sb.run_json(&["comments", "FILE"]);
    assert_eq!(open["threads"].as_array().unwrap().len(), 0);

    let all = sb.run_json(&["comments", "FILE", "--all"]);
    let comments = all["threads"][0]["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 2);
    assert_eq!(comments[1]["body"], "Fixed");
}

#[test]
fn reply_and_reopen_carry_a_conversation_through_the_binary() {
    let sb = sandbox("one\ntwo\n");
    sb.run_json(&["add", "FILE", "--lines", "1", "Why?", "--as", "scott"]);
    sb.run_json(&["resolve", "FILE", "c1", "--as", "claude"]);

    let replied = sb.run_json(&["reply", "FILE", "c1", "Not convinced", "--as", "scott"]);
    assert_eq!(replied["thread"]["status"], "open");
    sb.run_json(&[
        "resolve", "FILE", "c1", "--as", "claude", "--note", "Reworded",
    ]);
    let reopened = sb.run_json(&[
        "reopen", "FILE", "c1", "--as", "scott", "--note", "Still no",
    ]);
    assert_eq!(reopened["thread"]["status"], "open");

    let open = sb.run_json(&["comments", "FILE"]);
    let thread = &open["threads"][0];
    assert_eq!(thread["id"], "c1");
    let comments = thread["comments"].as_array().unwrap();
    let ids: Vec<&str> = comments.iter().map(|c| c["id"].as_str().unwrap()).collect();
    let bodies: Vec<&str> = comments
        .iter()
        .map(|c| c["body"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["c1", "c2", "c3", "c4"]);
    assert_eq!(bodies, ["Why?", "Not convinced", "Reworded", "Still no"]);
}

#[test]
fn reply_without_an_author_is_a_caller_error() {
    let sb = sandbox("one\n");
    sb.run_json(&["add", "FILE", "--lines", "1", "Why?", "--as", "scott"]);

    assert_failure(&sb.run(&["reply", "FILE", "c1", "Hi"]), 2, "missing_author");
}

#[test]
fn every_failure_kind_has_empty_stdout_one_json_line_and_its_exit_code() {
    let sb = sandbox("one\n");

    assert_failure(&sb.run(&["--frobnicate"]), 2, "usage");
    assert_failure(&sb.run(&["comments"]), 2, "usage");
    assert_failure(
        &sb.run(&["add", "FILE", "--lines", "1", "Hi"]),
        2,
        "missing_author",
    );
    assert_failure(
        &sb.run(&["resolve", "FILE", "c9", "--as", "claude"]),
        2,
        "not_found",
    );
    assert_failure(
        &sb.run(&["add", "FILE", "--lines", "5", "Hi", "--as", "x"]),
        2,
        "invalid_range",
    );
    assert_failure(
        &sb.run(&["comments", "/no/such/plan.md"]),
        1,
        "file_unreadable",
    );
}

#[test]
fn ptal_author_stands_in_for_the_as_flag() {
    let sb = sandbox("one\n");
    let file = sb.file.to_str().unwrap();

    let out = sb
        .command(&["add", file, "--lines", "1", "Hi"])
        .env("PTAL_AUTHOR", "claude")
        .output()
        .unwrap();

    assert!(out.status.success(), "{}", stderr(&out));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["thread"]["comments"][0]["author"], "claude");
}

#[test]
fn help_goes_to_stdout_and_exits_zero() {
    let sb = sandbox("one\n");

    let out = sb.run(&["--help"]);

    assert!(out.status.success());
    assert!(stderr(&out).is_empty());
    assert!(String::from_utf8_lossy(&out.stdout).contains("ptal resolve"));
}

#[test]
fn a_closed_stdout_pipe_ends_quietly() {
    let sb = sandbox("one\n");

    let mut child = sb
        .command(&["--help"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();

    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stderr(&out), "", "no panic message on a closed pipe");
}

/// A process with no resolvable data directory or config file.
fn without_data_dir(args: &[&str]) -> Output {
    let tmp = tempfile::tempdir().unwrap();
    Command::new(env!("CARGO_BIN_EXE_ptal"))
        .args(args)
        .env("PTAL_CONFIG", tmp.path().join("missing.toml"))
        .env_remove("PTAL_DATA_DIR")
        .env_remove("XDG_DATA_HOME")
        .env_remove("HOME")
        .env_remove("PTAL_AUTHOR")
        .env_remove("PTAL_ENTER")
        .env_remove("NO_COLOR")
        .output()
        .unwrap()
}

#[test]
fn help_and_version_need_no_data_dir() {
    for flag in ["--help", "--version"] {
        let out = without_data_dir(&[flag]);
        assert_eq!(out.status.code(), Some(0), "{flag}: {}", stderr(&out));
        assert_eq!(stderr(&out), "", "{flag}");
    }
}

#[test]
fn usage_errors_need_no_data_dir() {
    let out = without_data_dir(&["comments"]);
    assert_failure(&out, 2, "usage");
}

#[test]
fn a_command_that_needs_the_store_reports_no_data_dir() {
    let sb = sandbox("one\n");
    let file = sb.file.to_str().unwrap();
    let out = without_data_dir(&["comments", file]);
    assert_failure(&out, 1, "no_data_dir");
}

#[test]
fn a_bare_file_with_piped_stdio_is_a_json_error_and_touches_nothing() {
    let sb = sandbox("one\ntwo\n");
    let before = fs::read(&sb.file).unwrap();

    let out = sb
        .command(&[sb.file.to_str().unwrap()])
        .env("USER", "scott")
        .stdin(Stdio::null())
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8(out.stderr).unwrap();
    let json: serde_json::Value = serde_json::from_str(&stderr).unwrap();
    assert_eq!(json["error"]["code"], "not_a_terminal");
    assert_eq!(fs::read(&sb.file).unwrap(), before);
    assert!(!sb.data.exists());
}

#[test]
fn a_thread_follows_lines_inserted_above_it_across_processes() {
    let sb = sandbox("one\ntwo\nthree\n");
    sb.run_json(&["add", "FILE", "--lines", "2-3", "Why?", "--as", "scott"]);

    fs::write(&sb.file, "intro\n\none\ntwo\nthree\n").unwrap();

    let listed = sb.run_json(&["comments", "FILE"]);
    let thread = &listed["threads"][0];
    assert_eq!(thread["anchor"]["start_line"], 4);
    assert_eq!(thread["anchor"]["end_line"], 5);
    assert_eq!(thread["state"], "current");

    let replied = sb.run_json(&["reply", "FILE", "c1", "Because.", "--as", "claude"]);
    assert_eq!(replied["thread"]["anchor"]["start_line"], 4);
    assert_eq!(replied["thread"]["anchor"]["end_line"], 5);
    assert_eq!(sb.run_json(&["comments", "FILE"])["revision"], "r2");
}

#[test]
fn turns_pass_between_the_tui_and_separate_cli_processes() {
    let sb = sandbox("one\ntwo\n");
    assert_failure(
        &sb.run(&["handoff", "FILE", "--as", "claude"]),
        2,
        "not_your_turn",
    );

    // The human hands off as the TUI does, through the library.
    let reviews = ptal::review::Reviews::new(ptal::store::Store::new(&sb.data));
    reviews
        .hand_off(
            &sb.file,
            ptal::model::Side::Human,
            "scott",
            Some("Over to you"),
        )
        .unwrap();
    let seen = sb.run_json(&["comments", "FILE"]);
    assert_eq!(seen["review"]["turn"], "agent");
    assert_eq!(seen["review"]["latest"]["note"], "Over to you");
    assert_eq!(seen["review"]["latest"]["revision"], seen["revision"]);

    fs::write(&sb.file, "one\ntwo\nthree\n").unwrap();
    let handed = sb.run_json(&["handoff", "FILE", "--as", "claude", "--note", "Added three"]);
    assert_eq!(handed["review"]["turn"], "human");

    let back = sb.run_json(&["comments", "FILE"]);
    assert_eq!(back["review"]["turn"], "human");
    assert_eq!(back["review"]["latest"]["author"], "claude");
    assert_eq!(back["review"]["latest"]["note"], "Added three");
    assert_eq!(back["review"]["latest"]["revision"], "r2");
    assert_eq!(back["revision"], "r2");
}

#[test]
fn a_waiting_process_wakes_on_a_hand_off_from_another_process() {
    let sb = sandbox("one\n");
    let file = sb.file.to_str().unwrap();
    let check = sb.run_json(&["wait", "FILE", "--timeout", "0"]);
    assert_eq!(check["reason"], "timeout", "starts on the human's turn");
    // Bounded, so a broken wake-up fails as "timeout" instead of hanging.
    let mut waiter = sb
        .command(&["wait", file, "--timeout", "10"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        waiter.try_wait().unwrap().is_none(),
        "still waiting before the hand-off"
    );

    sb.run_json(&[
        "handoff", "FILE", "--side", "human", "--as", "scott", "--note", "Go",
    ]);

    let start = std::time::Instant::now();
    let out = waiter.wait_with_output().unwrap();
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    assert!(out.status.success(), "{}", stderr(&out));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["reason"], "turn");
    assert_eq!(json["review"]["latest"]["note"], "Go");
}

#[test]
fn a_wait_on_a_closed_review_returns_at_once() {
    let sb = sandbox("one\n");
    ptal::review::Reviews::new(ptal::store::Store::new(&sb.data))
        .close(&sb.file, "scott", Some(ptal::model::Verdict::Dropped), None)
        .unwrap();

    let start = std::time::Instant::now();
    let json = sb.run_json(&["wait", "FILE", "--timeout", "10"]);

    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(json["reason"], "closed");
    assert_eq!(json["review"]["verdict"], "dropped");
}

#[test]
fn skill_prints_the_bundled_skill() {
    let sb = sandbox("one\n");
    let plain = sb.run(&["skill"]);
    assert!(plain.status.success(), "{}", stderr(&plain));
    assert_eq!(stderr(&plain), "");
    let text = String::from_utf8(plain.stdout.clone()).unwrap();
    assert!(text.starts_with("---\n"), "{text}");
    assert!(text.contains("\nname: ptal-review\n"), "{text}");

    // Raw markdown with `--json` and when piped (the test's stdout is a pipe).
    let json = sb.run(&["skill", "--json"]);
    assert_eq!(json.stdout, plain.stdout);
}

#[test]
fn skill_takes_no_arguments() {
    let sb = sandbox("one\n");
    assert_failure(&sb.run(&["skill", "extra"]), 2, "usage");
}

#[test]
fn skill_needs_no_data_dir() {
    let out = without_data_dir(&["skill"]);
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn a_malformed_config_fails_before_the_command_or_tui_does_its_work() {
    let sb = sandbox("one\n");
    fs::write(&sb.config, "enter = [\n").unwrap();
    let config = sb.config.to_str().unwrap();

    for args in [&["comments", "FILE"][..], &["FILE"], &["config"]] {
        let out = sb.run(args);
        assert_failure(&out, 1, "config_invalid");
        assert!(stderr(&out).contains(config), "{}", stderr(&out));
    }
}

#[test]
fn an_unknown_config_key_names_the_file_and_key() {
    let sb = sandbox("one\n");
    fs::write(&sb.config, "bogus = 1\n").unwrap();

    for args in [&["comments", "FILE"][..], &["FILE"], &["config"]] {
        let out = sb.run(args);
        assert_failure(&out, 1, "config_invalid");
        let err = stderr(&out);
        assert!(err.contains(sb.config.to_str().unwrap()), "{err}");
        assert!(err.contains("bogus"), "{err}");
    }
}

#[test]
fn a_configured_data_dir_is_used_and_ptal_data_dir_still_overrides_it() {
    let sb = sandbox("one\ntwo\n");
    let configured = sb._tmp.path().join("configured-data");
    let other = sb._tmp.path().join("override-data");
    fs::write(
        &sb.config,
        format!("data_dir = \"{}\"\n", configured.display()),
    )
    .unwrap();
    let file = sb.file.to_str().unwrap();

    let add = sb
        .command(&["add", file, "--lines", "1", "Configured", "--as", "claude"])
        .env_remove("PTAL_DATA_DIR")
        .output()
        .unwrap();
    assert!(add.status.success(), "{}", stderr(&add));
    assert!(configured.exists(), "configured data dir was used");
    assert!(!sb.data.exists(), "sandbox PTAL_DATA_DIR was removed");

    let listed = sb
        .command(&["comments", file])
        .env_remove("PTAL_DATA_DIR")
        .output()
        .unwrap();
    assert!(listed.status.success(), "{}", stderr(&listed));
    let json: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(json["threads"][0]["comments"][0]["body"], "Configured");

    let config = sb
        .command(&["config"])
        .env_remove("PTAL_DATA_DIR")
        .output()
        .unwrap();
    assert!(config.status.success(), "{}", stderr(&config));
    let json: serde_json::Value = serde_json::from_slice(&config.stdout).unwrap();
    assert_eq!(
        json["settings"]["data_dir"],
        serde_json::json!({"value": configured.to_string_lossy(), "source": "file"})
    );

    let override_add = sb
        .command(&["add", file, "--lines", "2", "Override", "--as", "claude"])
        .env("PTAL_DATA_DIR", &other)
        .output()
        .unwrap();
    assert!(override_add.status.success(), "{}", stderr(&override_add));
    assert!(other.exists(), "PTAL_DATA_DIR override was used");

    let other_list = sb
        .command(&["comments", file])
        .env("PTAL_DATA_DIR", &other)
        .output()
        .unwrap();
    assert!(other_list.status.success(), "{}", stderr(&other_list));
    let json: serde_json::Value = serde_json::from_slice(&other_list.stdout).unwrap();
    let threads = json["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0]["comments"][0]["body"], "Override");

    let configured_list = sb
        .command(&["comments", file])
        .env_remove("PTAL_DATA_DIR")
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&configured_list.stdout).unwrap();
    assert_eq!(json["threads"][0]["comments"][0]["body"], "Configured");
}

#[test]
fn invalid_data_dir_in_the_config_is_config_invalid_for_every_entry_point() {
    let sb = sandbox("one\n");
    fs::write(&sb.config, "data_dir = \"relative/path\"\n").unwrap();

    for args in [&["comments", "FILE"][..], &["FILE"], &["config"]] {
        let out = sb.run(args);
        assert_failure(&out, 1, "config_invalid");
        let err = stderr(&out);
        assert!(err.contains("data_dir"), "{err}");
        assert!(err.contains(sb.config.to_str().unwrap()), "{err}");
    }
}

#[test]
fn config_loads_from_the_xdg_path_when_ptal_config_is_unset() {
    let sb = sandbox("one\n");
    let xdg = sb._tmp.path().join("xdg");
    let path = xdg.join("ptal").join("config.toml");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "enter = \"newline\"\n").unwrap();

    let out = sb
        .command(&["config"])
        .env_remove("PTAL_CONFIG")
        .env("XDG_CONFIG_HOME", &xdg)
        .output()
        .unwrap();

    assert!(out.status.success(), "{}", stderr(&out));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["path"], path.to_string_lossy().as_ref());
    assert_eq!(json["exists"], true);
    assert_eq!(
        json["settings"]["enter"],
        serde_json::json!({"value": "newline", "source": "file"})
    );
}

#[test]
fn help_version_usage_and_skill_do_not_read_the_config() {
    let sb = sandbox("one\n");
    fs::write(&sb.config, "bogus = 1\n").unwrap();

    for flags in [&["--help"][..], &["--version"]] {
        let out = sb.run(flags);
        assert!(out.status.success(), "{flags:?}: {}", stderr(&out));
        assert_eq!(stderr(&out), "", "{flags:?}");
    }
    assert_failure(&sb.run(&["comments"]), 2, "usage");
    let skill = sb.run(&["skill"]);
    assert!(skill.status.success(), "{}", stderr(&skill));
}

#[test]
fn an_invalid_enter_in_the_config_is_config_invalid() {
    let sb = sandbox("one\n");
    fs::write(&sb.config, "enter = \"bogus\"\n").unwrap();

    for args in [&["comments", "FILE"][..], &["FILE"]] {
        let out = sb.run(args);
        assert_failure(&out, 1, "config_invalid");
        let err = stderr(&out);
        assert!(err.contains("enter"), "{err}");
        assert!(err.contains(sb.config.to_str().unwrap()), "{err}");
    }
}

#[test]
fn an_invalid_ptal_enter_is_usage_before_the_terminal_check() {
    let sb = sandbox("one\n");
    let out = sb
        .command(&[sb.file.to_str().unwrap()])
        .env("PTAL_ENTER", "bogus")
        .output()
        .unwrap();

    assert_failure(&out, 2, "usage");
    assert!(stderr(&out).contains("PTAL_ENTER"), "{}", stderr(&out));
}

#[test]
fn an_invalid_ptal_enter_is_usage_for_ptal_config_too() {
    let sb = sandbox("one\n");
    let out = sb
        .command(&["config"])
        .env("PTAL_ENTER", "bogus")
        .output()
        .unwrap();

    assert_failure(&out, 2, "usage");
    assert!(stderr(&out).contains("PTAL_ENTER"), "{}", stderr(&out));
}

#[test]
fn config_reports_the_user_environment_as_the_author_source() {
    let sb = sandbox("one\n");
    let out = sb.command(&["config"]).env("USER", "Bob").output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        json["settings"]["author"],
        serde_json::json!({"value": "Bob", "source": "env"})
    );
}

#[test]
fn cli_ignores_the_configured_author_and_still_needs_as_or_ptal_author() {
    let sb = sandbox("one\ntwo\n");
    fs::write(&sb.config, "author = \"Alice\"\n").unwrap();
    let file = sb.file.to_str().unwrap();

    assert_failure(
        &sb.run(&["add", "FILE", "--lines", "1", "Hi"]),
        2,
        "missing_author",
    );
    sb.run_json(&["add", "FILE", "--lines", "1", "Hi", "--as", "claude"]);
    assert_failure(&sb.run(&["reply", "FILE", "c1", "Hi"]), 2, "missing_author");

    let listed = sb.run_json(&["comments", file]);
    assert_eq!(listed["threads"][0]["comments"][0]["author"], "claude");

    let config = sb.command(&["config"]).env("USER", "Bob").output().unwrap();
    assert!(config.status.success(), "{}", stderr(&config));
    let json: serde_json::Value = serde_json::from_slice(&config.stdout).unwrap();
    assert_eq!(
        json["settings"]["author"],
        serde_json::json!({"value": "Alice", "source": "file"})
    );
}

#[test]
fn an_invalid_ptal_enter_does_not_break_agent_commands() {
    let sb = sandbox("one\n");
    let file = sb.file.to_str().unwrap();

    let comments = sb
        .command(&["comments", file])
        .env("PTAL_ENTER", "bogus")
        .output()
        .unwrap();
    assert!(comments.status.success(), "{}", stderr(&comments));
    let json: serde_json::Value = serde_json::from_slice(&comments.stdout).unwrap();
    assert_eq!(json["threads"], serde_json::json!([]));

    let wait = sb
        .command(&["wait", file, "--timeout", "0"])
        .env("PTAL_ENTER", "bogus")
        .output()
        .unwrap();
    assert!(wait.status.success(), "{}", stderr(&wait));
    let json: serde_json::Value = serde_json::from_slice(&wait.stdout).unwrap();
    assert_eq!(json["reason"], "timeout");
}

#[test]
fn config_prints_json_with_path_existence_and_sources_through_the_binary() {
    let sb = sandbox("one\n");

    let missing = sb.run_json(&["config"]);
    assert_eq!(missing["path"], sb.config.to_string_lossy().as_ref());
    assert_eq!(missing["exists"], false);
    assert_eq!(
        missing["settings"]["enter"],
        serde_json::json!({"value": "auto", "source": "default"})
    );

    fs::write(&sb.config, "enter = \"save\"\n").unwrap();
    let found = sb.run_json(&["config"]);
    assert_eq!(found["exists"], true);
    assert_eq!(
        found["settings"]["enter"],
        serde_json::json!({"value": "save", "source": "file"})
    );

    let out = sb
        .command(&["config"])
        .env("PTAL_ENTER", "newline")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let overridden: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        overridden["settings"]["enter"],
        serde_json::json!({"value": "newline", "source": "env"})
    );
}

#[test]
fn config_needs_no_home_or_data_dir_and_setting_works_without_a_config_path() {
    let out = Command::new(env!("CARGO_BIN_EXE_ptal"))
        .arg("config")
        .env_remove("PTAL_CONFIG")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("HOME")
        .env_remove("XDG_DATA_HOME")
        .env_remove("PTAL_DATA_DIR")
        .env_remove("PTAL_AUTHOR")
        .env_remove("PTAL_ENTER")
        .env_remove("NO_COLOR")
        .env_remove("USER")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stderr(&out), "");
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "path": null,
            "exists": false,
            "settings": {
                "author": {"value": null, "source": "default"},
                "data_dir": {"value": null, "source": "default"},
                "enter": {"value": "auto", "source": "default"}
            }
        })
    );
}

#[test]
fn config_takes_no_file_argument_and_rejects_flags_that_are_not_global() {
    let sb = sandbox("one\n");

    assert_failure(&sb.run(&["config", "extra"]), 2, "usage");
    assert_failure(&sb.run(&["config", "--enter", "save"]), 2, "usage");
    let json = sb.run_json(&["config", "--json"]);
    assert_eq!(json["exists"], false);
}

#[test]
fn a_broken_config_makes_ptal_config_fail_with_config_invalid() {
    let sb = sandbox("one\n");
    fs::write(&sb.config, "enter = \"bogus\"\n").unwrap();

    let out = sb.run(&["config"]);

    assert_failure(&out, 1, "config_invalid");
    let err = stderr(&out);
    assert!(err.contains(sb.config.to_str().unwrap()), "{err}");
    assert!(err.contains("enter"), "{err}");
}
