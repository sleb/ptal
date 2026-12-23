//! The TUI end to end without a terminal: scripted keys through `tui::step`
//! against a real `Reviews` over a temp directory.

use std::fs;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::process::Command;

use ptal::model::Side;
use ptal::review::{Reviews, SystemClock};
use ptal::store::Store;
use ptal::tui::app::{App, Back, Event, Mode, Target};
use ptal::tui::render::render;
use ptal::tui::{EnterKeys, Watch, load, open, refresh, step};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Color, Modifier};

const COLS: u16 = 60;
const ROWS: u16 = 24;

struct Sandbox {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    file: PathBuf,
    reviews: Reviews<SystemClock>,
}

fn sandbox(content: &str) -> Sandbox {
    sandbox_named("plan.md", content)
}

fn sandbox_named(name: &str, content: &str) -> Sandbox {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join(name);
    fs::write(&file, content).unwrap();
    let data = tmp.path().join("data");
    let reviews = Reviews::new(Store::new(&data));
    Sandbox {
        _tmp: tmp,
        data,
        file,
        reviews,
    }
}

impl Sandbox {
    /// [`Sandbox::press`] `before`, then type `text`, then `after`.
    fn press_typing(
        &self,
        app: &mut App,
        before: &[&str],
        text: &str,
        after: &[&str],
    ) -> ControlFlow<()> {
        let typed = typing(text);
        let mut keys: Vec<&str> = before.to_vec();
        keys.extend(typed.iter().map(String::as_str));
        keys.extend(after);
        self.press(app, &keys)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ptal"));
        cmd.args(args)
            .env("PTAL_DATA_DIR", &self.data)
            .env("PTAL_CONFIG", self._tmp.path().join("config.toml"))
            .env_remove("PTAL_AUTHOR")
            .env_remove("PTAL_ENTER")
            .env_remove("NO_COLOR");
        cmd
    }

    fn open(&self) -> App {
        self.open_with(true)
    }

    fn open_with(&self, color: bool) -> App {
        self.open_with_enter(color, EnterKeys::Newline)
    }

    fn open_with_enter(&self, color: bool, enter: EnterKeys) -> App {
        let view = load(&self.reviews, &self.file).unwrap();
        open(view, &self.file, "scott", (COLS, ROWS), color, enter)
    }

    /// Feed `keys` through `step`; `Break` stops the script early.
    fn press(&self, app: &mut App, keys: &[&str]) -> ControlFlow<()> {
        self.press_as(app, keys, "scott")
    }

    fn press_as(&self, app: &mut App, keys: &[&str], author: &str) -> ControlFlow<()> {
        for name in keys {
            let event = Event::Key(key(name));
            step(app, event, &self.reviews, &self.file, author)?;
        }
        ControlFlow::Continue(())
    }
}

fn key(name: &str) -> KeyEvent {
    if let Some(c) = name.strip_prefix("ctrl+") {
        let c = c.chars().next().unwrap();
        return KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
    }
    if name == "shift+enter" {
        return KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT);
    }
    if name == "alt+enter" {
        return KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT);
    }
    let code = match name {
        "enter" => KeyCode::Enter,
        "esc" => KeyCode::Esc,
        "tab" => KeyCode::Tab,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "backspace" => KeyCode::Backspace,
        n if n.chars().count() == 1 => KeyCode::Char(n.chars().next().unwrap()),
        n => panic!("unknown key {n}"),
    };
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// The keys that type `text` into a comment box, each `\n` as `enter`.
fn typing(text: &str) -> Vec<String> {
    text.chars()
        .map(|c| match c {
            '\n' => "enter".to_string(),
            c => c.to_string(),
        })
        .collect()
}

fn draw(app: &App) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(COLS, ROWS)).unwrap();
    terminal.draw(|frame| render(app, frame)).unwrap();
    terminal.backend().buffer().clone()
}

fn screen(app: &App) -> String {
    let buffer = draw(app);
    buffer
        .content()
        .chunks(usize::from(COLS))
        .map(|row| {
            row.iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

const PLAN: &str = "one\ntwo\nthree\nfour\nfive\n";

#[test]
fn commenting_on_a_line_and_quitting_leaves_a_thread_for_the_cli() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();

    let flow = sb.press(&mut app, &["j", "j", "enter", "h", "i", "ctrl+s", "q"]);

    assert_eq!(flow, ControlFlow::Break(()));
    let threads = sb.reviews.view(&sb.file, false).unwrap().threads;
    assert_eq!(threads.len(), 1);
    let thread = &threads[0].thread;
    assert_eq!((thread.anchor.start_line, thread.anchor.end_line), (3, 3));
    assert_eq!(thread.anchor.quote, "three");
    assert_eq!(thread.comments[0].author, "scott");
    assert_eq!(thread.comments[0].body, "hi");

    // The same facts on the real command's output.
    let out = sb
        .command(&["comments", sb.file.to_str().unwrap()])
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let anchor = &json["threads"][0]["anchor"];
    assert_eq!(anchor["start_line"], 3);
    assert_eq!(anchor["end_line"], 3);
    assert_eq!(anchor["quote"], "three");
    assert_eq!(json["threads"][0]["comments"][0]["author"], "scott");
    assert_eq!(json["threads"][0]["comments"][0]["body"], "hi");
}

#[test]
fn a_saved_comment_shows_in_the_gutter_and_after_reopening() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();

    let flow = sb.press(&mut app, &["j", "j", "enter", "x", "ctrl+s"]);

    assert_eq!(flow, ControlFlow::Continue(()));
    assert!(app.marker(2).is_some());
    assert_eq!(app.status(), Some("added c1"));
    let reopened = sb.open();
    assert!(
        screen(&reopened).contains("● 3│three"),
        "{}",
        screen(&reopened)
    );
    assert!(screen(&reopened).contains("  2│two"));
}

#[test]
fn a_long_prose_line_is_readable_in_full_across_wrapped_rows() {
    let words: Vec<String> = (0..30).map(|i| format!("word{i:02}")).collect();
    let long = words.join(" ");
    assert!(long.len() > 200);
    let sb = sandbox(&format!("intro\n{long}\noutro\n"));

    let text = screen(&sb.open());

    for word in &words {
        assert!(text.contains(word.as_str()), "{word} missing from\n{text}");
    }
    assert!(text.contains("outro"));
}

#[test]
fn threads_added_with_a_range_mark_every_line_on_open() {
    let sb = sandbox(PLAN);
    sb.reviews
        .add_thread(&sb.file, 2, 4, "range", "claude")
        .unwrap();

    let app = sb.open();

    let marked: Vec<bool> = (0..5).map(|i| app.marker(i).is_some()).collect();
    assert_eq!(marked, [false, true, true, true, false]);
}

#[test]
fn a_save_against_a_file_that_shrank_is_refused_keeps_the_draft_and_refreshes() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();
    let typing = sb.press(&mut app, &["G", "enter", "o", "k"]);
    assert_eq!(typing, ControlFlow::Continue(()));
    fs::write(&sb.file, "one\ntwo\n").unwrap();

    let flow = sb.press(&mut app, &["ctrl+s"]);

    assert_eq!(flow, ControlFlow::Continue(()));
    assert!(
        matches!(
            app.mode(),
            Mode::Input { draft, back: Back::Normal, target: Target::NewThread, .. }
                if draft.text() == "ok" && draft.cursor() == 2
        ),
        "{:?}",
        app.mode()
    );
    assert_eq!(app.status(), Some("the file changed: look again"));
    let rendered = screen(&app);
    assert!(
        rendered.contains("└the file changed: look again"),
        "{rendered}"
    );
    assert!(rendered.contains("│ok"), "{rendered}");
    assert_eq!(app.lines(), ["one", "two"], "the screen shows the file now");
    assert!(sb.reviews.view(&sb.file, true).unwrap().threads.is_empty());
}

#[test]
fn a_failed_range_save_shows_the_error_under_the_range_title() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();
    let _ = sb.press(&mut app, &["j", "j", "v", "j", "enter", "o", "k"]);
    fs::write(&sb.file, "one\ntwo\n").unwrap();

    let flow = sb.press(&mut app, &["ctrl+s"]);

    assert_eq!(flow, ControlFlow::Continue(()));
    let rendered = screen(&app);
    assert!(
        rendered.contains("┌Comment on line 2 as scott"),
        "the range followed the shrink:\n{rendered}"
    );
    assert!(rendered.contains("│ok"), "{rendered}");
    assert!(
        rendered.contains("└the file changed: look again"),
        "{rendered}"
    );
    assert!(sb.reviews.view(&sb.file, true).unwrap().threads.is_empty());
}

#[test]
fn the_reviewed_file_is_not_modified_by_a_comment_round() {
    let sb = sandbox(PLAN);
    let before = (
        fs::read(&sb.file).unwrap(),
        fs::metadata(&sb.file).unwrap().modified().unwrap(),
    );
    let mut app = sb.open();

    let _ = sb.press(&mut app, &["j", "enter", "n", "o", "ctrl+s", "q"]);

    let after = (
        fs::read(&sb.file).unwrap(),
        fs::metadata(&sb.file).unwrap().modified().unwrap(),
    );
    assert_eq!(before, after);
}

/// The comments command's JSON for the sandbox's file, via the real binary.
fn cli_comments(sb: &Sandbox) -> serde_json::Value {
    let out = sb
        .command(&["comments", sb.file.to_str().unwrap()])
        .output()
        .unwrap();
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn a_table_shows_aligned_and_a_comment_on_a_row_anchors_to_its_raw_line() {
    let sb = sandbox("intro\n| Step | Owner |\n|---|---|\n| build | ci |\noutro\n");
    let mut app = sb.open();

    let text = screen(&app);
    for row in [
        "  2│ Step  │ Owner",
        "  3│───────┼───────",
        "  4│ build │ ci",
    ] {
        assert!(text.contains(row), "{row:?} missing from\n{text}");
    }

    let flow = sb.press(&mut app, &["j", "j", "j", "enter", "h", "i", "ctrl+s"]);

    assert_eq!(flow, ControlFlow::Continue(()));
    let json = cli_comments(&sb);
    let anchor = &json["threads"][0]["anchor"];
    assert_eq!(anchor["start_line"], 4);
    assert_eq!(anchor["end_line"], 4);
    assert_eq!(anchor["quote"], "| build | ci |");
}

#[test]
fn a_wide_tables_long_cell_wraps_in_its_column_and_a_comment_quotes_the_raw_line() {
    let words: Vec<String> = (0..40).map(|i| format!("word{i:02}")).collect();
    let long = words.join(" ");
    assert!(long.len() > 250);
    let row = format!("| 1 | {long} |");
    let sb = sandbox(&format!(
        "intro\n| Q | Decision |\n|---|---|\n{row}\noutro\n"
    ));
    let mut app = sb.open();

    let text = screen(&app);
    let wrapped: Vec<&str> = text.lines().filter(|l| l.contains("word")).collect();
    assert!(wrapped.len() > 1, "the cell wraps:\n{text}");
    for line in &wrapped {
        assert!(
            line.contains(" │ "),
            "{line:?} is not in its column\n{text}"
        );
        assert!(!line.contains('|'), "{line:?} shows raw\n{text}");
    }
    for word in &words {
        assert!(text.contains(word.as_str()), "{word} missing from\n{text}");
    }

    let flow = sb.press(&mut app, &["j", "j", "j", "enter", "h", "i", "ctrl+s"]);

    assert_eq!(flow, ControlFlow::Continue(()));
    let json = cli_comments(&sb);
    let anchor = &json["threads"][0]["anchor"];
    assert_eq!(anchor["start_line"], 4);
    assert_eq!(anchor["end_line"], 4);
    assert_eq!(anchor["quote"], row.as_str());
}

#[test]
fn a_ragged_table_shows_its_raw_text() {
    let sb = sandbox("| a | b |\n|---|---|\n| 1 | 2 | 3 |\n");

    let text = screen(&sb.open());

    for (n, line) in ["| a | b |", "|---|---|", "| 1 | 2 | 3 |"]
        .iter()
        .enumerate()
    {
        let row = format!("  {}│{line}", n + 1);
        assert!(text.contains(&row), "{row:?} missing from\n{text}");
    }
}

#[test]
fn a_configured_data_dir_is_shared_by_the_cli_and_tui() {
    use ptal::config;

    let sb = sandbox(PLAN);
    let custom = sb._tmp.path().join("configured-data");
    let config_path = sb._tmp.path().join("config.toml");
    fs::write(
        &config_path,
        format!("data_dir = \"{}\"\n", custom.display()),
    )
    .unwrap();
    let facts = config::Facts {
        ptal_config: Some(config_path.clone().into_os_string()),
        ..config::Facts::default()
    };
    let settings = config::resolve(
        config::load(&facts).unwrap(),
        &facts,
        config::Flags::default(),
    )
    .unwrap();
    let dir = settings.data_dir.value.expect("configured data dir");
    assert_eq!(dir, custom);
    let tui_reviews = Reviews::new(Store::new(&dir));

    let out = sb
        .command(&[
            "add",
            sb.file.to_str().unwrap(),
            "--lines",
            "1",
            "From CLI",
            "--as",
            "claude",
        ])
        .env("PTAL_CONFIG", &config_path)
        .env_remove("PTAL_DATA_DIR")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let view = load(&tui_reviews, &sb.file).unwrap();
    assert_eq!(view.threads.len(), 1);
    assert_eq!(view.threads[0].thread.comments[0].author, "claude");
    assert_eq!(view.threads[0].thread.comments[0].body, "From CLI");
}

#[test]
fn an_agent_reply_shows_as_waiting_and_is_readable_in_the_panel() {
    let sb = sandbox(PLAN);
    sb.reviews
        .add_thread(&sb.file, 3, 3, "Is this the right name?", "scott")
        .unwrap();
    sb.reviews
        .reply(&sb.file, "c1", "Renamed it, see the diff.", "claude")
        .unwrap();

    let mut app = sb.open();

    assert!(screen(&app).contains("◆ 3│three"), "{}", screen(&app));
    let _ = sb.press(&mut app, &["j", "j", "enter"]);
    let panel = screen(&app);
    assert!(panel.contains("c1 open"), "{panel}");
    assert!(panel.contains("> three"), "{panel}");
    assert!(panel.contains("Is this the right name?"), "{panel}");
    assert!(panel.contains("claude ·"), "{panel}");
    assert!(panel.contains("Renamed it, see the diff."), "{panel}");
}

#[test]
fn a_configured_tui_author_attributes_actions_and_waiting_marker() {
    use ptal::config;

    let sb = sandbox(PLAN);
    let config_path = sb._tmp.path().join("config.toml");
    fs::write(&config_path, "author = \"Piper\"\n").unwrap();
    let facts = config::Facts {
        ptal_config: Some(config_path.into_os_string()),
        ..config::Facts::default()
    };
    let settings = config::resolve(
        config::load(&facts).unwrap(),
        &facts,
        config::Flags::default(),
    )
    .unwrap();
    let author = settings.author.value.as_deref().expect("configured author");
    assert_eq!(author, "Piper");

    sb.reviews
        .add_thread(&sb.file, 3, 3, "rename?", "claude")
        .unwrap();
    let view = load(&sb.reviews, &sb.file).unwrap();
    let mut app = open(
        view,
        &sb.file,
        author,
        (COLS, ROWS),
        true,
        EnterKeys::Newline,
    );
    assert!(screen(&app).contains("◆ 3│three"), "{}", screen(&app));

    let _ = sb.press_as(
        &mut app,
        &["j", "j", "enter", "r", "h", "i", "ctrl+s"],
        author,
    );
    let all = sb.reviews.view(&sb.file, true).unwrap().threads;
    assert_eq!(all[0].thread.comments.last().unwrap().author, "Piper");
    let _ = sb.press_as(&mut app, &["esc"], author);
    assert!(screen(&app).contains("● 3│three"), "{}", screen(&app));

    let _ = sb.press_as(&mut app, &["enter", "x"], author);
    let all = sb.reviews.view(&sb.file, true).unwrap().threads;
    assert!(
        matches!(
            &all[0].thread.status,
            ptal::model::Status::Resolved { resolved_by, .. } if resolved_by == "Piper"
        ),
        "{:?}",
        all[0].thread.status
    );
    let _ = sb.press_as(&mut app, &["esc"], author);
    assert!(screen(&app).contains("○ 3│three"), "{}", screen(&app));

    let _ = sb.press_as(&mut app, &["enter", "o"], author);
    let all = sb.reviews.view(&sb.file, true).unwrap().threads;
    assert!(matches!(all[0].thread.status, ptal::model::Status::Open));

    let _ = sb.press_as(
        &mut app,
        &["esc", "G", "enter", "n", "e", "w", "ctrl+s"],
        author,
    );
    let all = sb.reviews.view(&sb.file, true).unwrap().threads;
    let added = all
        .iter()
        .find(|view| view.thread.comments.len() == 1 && view.thread.comments[0].body == "new")
        .expect("new thread saved");
    assert_eq!(added.thread.comments[0].author, "Piper");
}

#[test]
fn a_from_the_panel_adds_a_second_thread_beside_the_first() {
    let sb = sandbox(PLAN);
    sb.reviews
        .add_thread(&sb.file, 3, 3, "first", "claude")
        .unwrap();
    let before = (
        fs::read(&sb.file).unwrap(),
        fs::metadata(&sb.file).unwrap().modified().unwrap(),
    );
    let mut app = sb.open();

    let flow = sb.press(&mut app, &["j", "j", "enter", "a", "s", "e", "c", "ctrl+s"]);

    assert_eq!(flow, ControlFlow::Continue(()));
    let panel = screen(&app);
    assert!(panel.contains("c2 open"), "{panel}");
    assert!(panel.contains("first"), "{panel}");
    let json = cli_comments(&sb);
    let threads = json["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 2);
    for thread in threads {
        assert_eq!(thread["anchor"]["start_line"], 3);
    }
    assert_eq!(threads[1]["comments"][0]["author"], "scott");
    assert_eq!(threads[1]["comments"][0]["body"], "sec");
    let after = (
        fs::read(&sb.file).unwrap(),
        fs::metadata(&sb.file).unwrap().modified().unwrap(),
    );
    assert_eq!(before, after, "the reviewed file is untouched");
}

#[test]
fn a_resolved_thread_shows_hollow_and_is_listed_as_resolved_by_the_agent() {
    let sb = sandbox(PLAN);
    sb.reviews
        .add_thread(&sb.file, 3, 3, "rename?", "scott")
        .unwrap();
    sb.reviews
        .resolve(&sb.file, "c1", "claude", Some("done"))
        .unwrap();

    let mut app = sb.open();

    assert!(screen(&app).contains("○ 3│three"), "{}", screen(&app));
    let _ = sb.press(&mut app, &["j", "j", "enter"]);
    assert!(
        screen(&app).contains("c1 resolved by claude"),
        "{}",
        screen(&app)
    );
    let _ = sb.press(&mut app, &["esc"]);
    assert_eq!(app.mode(), &Mode::Normal);
}

#[test]
fn r_replies_to_the_selected_thread_and_the_comment_lands_last() {
    let sb = sandbox(PLAN);
    sb.reviews
        .add_thread(&sb.file, 3, 3, "rename?", "scott")
        .unwrap();
    sb.reviews
        .reply(&sb.file, "c1", "Renamed it.", "claude")
        .unwrap();
    let mut app = sb.open();
    assert!(screen(&app).contains("◆ 3│three"), "{}", screen(&app));

    let flow = sb.press(&mut app, &["j", "j", "enter", "r", "t", "h", "x", "ctrl+s"]);

    assert_eq!(flow, ControlFlow::Continue(()));
    let json = cli_comments(&sb);
    let comments = json["threads"][0]["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 3);
    assert_eq!(comments[2]["author"], "scott");
    assert_eq!(comments[2]["body"], "thx");
    let panel = screen(&app);
    assert!(matches!(app.mode(), Mode::Panel { .. }), "{panel}");
    assert!(panel.contains("thx"), "{panel}");
    assert!(panel.contains("replied c1"), "{panel}");
    let _ = sb.press(&mut app, &["esc"]);
    assert!(screen(&app).contains("● 3│three"), "{}", screen(&app));
}

#[cfg(unix)]
#[test]
fn a_failed_reply_keeps_the_draft_and_shows_the_error() {
    use std::os::unix::fs::PermissionsExt;

    let sb = sandbox(PLAN);
    sb.reviews
        .add_thread(&sb.file, 3, 3, "rename?", "claude")
        .unwrap();
    let mut app = sb.open();
    let _ = sb.press(&mut app, &["j", "j", "enter", "r", "o", "k"]);
    // A read-only store directory makes the write fail without touching
    // the thread, so the failure is the store's, not the model's.
    let mut dirs = vec![sb.data.clone()];
    let mut all = vec![];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            if entry.file_type().unwrap().is_dir() {
                dirs.push(entry.path());
            }
        }
        all.push(dir);
    }
    for dir in &all {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
    }

    let flow = sb.press(&mut app, &["ctrl+s"]);

    for dir in &all {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert_eq!(flow, ControlFlow::Continue(()));
    assert!(
        matches!(app.mode(), Mode::Input { draft, target: Target::Reply(id), .. } if draft.text() == "ok" && id == "c1"),
        "{:?}",
        app.mode()
    );
    let status = app.status().unwrap();
    assert!(status.to_lowercase().contains("permission"), "{status}");
    // The message is on the box's bottom border, cut with `…` at the inner
    // width: a long store path may push its tail past the corner. The OS
    // message is one ASCII row, so a char is a cell.
    let rendered = screen(&app);
    assert!(rendered.contains("┌Reply to c1 as scott"), "{rendered}");
    assert!(rendered.contains("│ok"), "{rendered}");
    let inner = usize::from(COLS - 2);
    let shown: String = if status.chars().count() <= inner {
        status.to_string()
    } else {
        status.chars().take(inner - 1).chain(['…']).collect()
    };
    let dashes = "─".repeat(inner - shown.chars().count());
    let border = format!("└{shown}{dashes}┘");
    assert!(
        rendered.lines().any(|row| row == border),
        "{border}\n{rendered}"
    );
    assert_eq!(
        cli_comments(&sb)["threads"][0]["comments"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn x_resolves_the_selected_thread_and_it_leaves_the_default_listing() {
    let sb = sandbox(PLAN);
    sb.reviews
        .add_thread(&sb.file, 3, 3, "rename?", "claude")
        .unwrap();
    let mut app = sb.open();

    let flow = sb.press(&mut app, &["j", "j", "enter", "x"]);

    assert_eq!(flow, ControlFlow::Continue(()));
    assert_eq!(cli_comments(&sb)["threads"].as_array().unwrap().len(), 0);
    let all = sb.reviews.view(&sb.file, true).unwrap().threads;
    assert!(
        matches!(&all[0].thread.status, ptal::model::Status::Resolved { resolved_by, .. } if resolved_by == "scott"),
        "{:?}",
        all[0].thread.status
    );
    let panel = screen(&app);
    assert!(panel.contains("c1 resolved by scott"), "{panel}");
    assert!(panel.contains("resolved c1"), "{panel}");
    assert!(panel.contains("o:reopen"), "{panel}");
    let _ = sb.press(&mut app, &["esc"]);
    assert!(screen(&app).contains("○ 3│three"), "{}", screen(&app));
}

#[test]
fn o_reopens_a_thread_the_agent_resolved_and_a_reply_reopens_too() {
    let sb = sandbox(PLAN);
    for line in [2, 4] {
        sb.reviews
            .add_thread(&sb.file, line, line, "q", "scott")
            .unwrap();
    }
    sb.reviews.resolve(&sb.file, "c1", "claude", None).unwrap();
    sb.reviews.resolve(&sb.file, "c2", "claude", None).unwrap();
    let mut app = sb.open();

    // o on line 2
    let _ = sb.press(&mut app, &["j", "enter", "o"]);
    assert!(screen(&app).contains("c1 open"), "{}", screen(&app));
    let _ = sb.press(&mut app, &["esc"]);
    assert!(screen(&app).contains("● 2│"), "{}", screen(&app));
    // r on line 4 (resolved) reopens
    let _ = sb.press(&mut app, &["j", "j", "enter", "r", "y", "ctrl+s"]);

    let json = cli_comments(&sb);
    let threads = json["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 2);
    for t in threads {
        assert_eq!(t["status"], "open");
        assert!(t.get("resolved_by").is_none() || t["resolved_by"].is_null());
    }
}

/// `(comment count, status)` of every thread in the CLI's `--all` listing.
fn shape(sb: &Sandbox) -> Vec<(usize, String)> {
    sb.reviews
        .view(&sb.file, true)
        .unwrap()
        .threads
        .iter()
        .map(|v| {
            let status = match v.thread.status {
                ptal::model::Status::Open => "open",
                ptal::model::Status::Resolved { .. } => "resolved",
            };
            (v.thread.comments.len(), status.to_string())
        })
        .collect()
}

#[test]
fn with_two_threads_on_a_line_each_action_touches_only_the_selected_one() {
    let sb = sandbox(PLAN);
    for body in ["first", "second"] {
        sb.reviews
            .add_thread(&sb.file, 3, 3, body, "claude")
            .unwrap();
    }
    let mut app = sb.open();
    let _ = sb.press(&mut app, &["j", "j", "enter"]);
    assert_eq!(shape(&sb), [(1, "open".into()), (1, "open".into())]);

    let _ = sb.press(&mut app, &["tab", "r", "y", "ctrl+s"]);
    assert_eq!(shape(&sb), [(1, "open".into()), (2, "open".into())]);

    let _ = sb.press(&mut app, &["x"]);
    assert_eq!(shape(&sb), [(1, "open".into()), (2, "resolved".into())]);

    let _ = sb.press(&mut app, &["tab", "x"]);
    assert_eq!(shape(&sb), [(1, "resolved".into()), (2, "resolved".into())]);

    let _ = sb.press(&mut app, &["o"]);
    assert_eq!(shape(&sb), [(1, "open".into()), (2, "resolved".into())]);
}

#[test]
fn a_second_round_with_the_agent_runs_end_to_end() {
    let sb = sandbox(PLAN);
    let before = (
        fs::read(&sb.file).unwrap(),
        fs::metadata(&sb.file).unwrap().modified().unwrap(),
    );
    let file = sb.file.to_str().unwrap();
    // The agent's side: the real binary, as `claude`.
    let agent = |args: &[&str]| {
        let out = sb.command(args).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let last_comment = || {
        let json = cli_comments(&sb);
        let comments = json["threads"][0]["comments"].as_array().unwrap().clone();
        comments.last().unwrap().clone()
    };

    // Round 1: the human comments in the TUI, the agent answers.
    let mut app = sb.open();
    let _ = sb.press(&mut app, &["j", "j", "enter", "w", "h", "y", "ctrl+s", "q"]);
    agent(&["reply", file, "c1", "Because.", "--as", "claude"]);

    // Round 2: the TUI shows the agent waiting; the human replies.
    let mut app = sb.open();
    assert!(screen(&app).contains("◆ 3│three"), "{}", screen(&app));
    let _ = sb.press(&mut app, &["j", "j", "enter", "r", "o", "k", "ctrl+s"]);
    assert_eq!(last_comment()["author"], "scott");
    assert_eq!(last_comment()["body"], "ok");

    // The agent resolves; reopening the TUI shows it hollow; `o` reopens.
    agent(&["resolve", file, "c1", "--as", "claude"]);
    assert_eq!(cli_comments(&sb)["threads"].as_array().unwrap().len(), 0);
    let mut app = sb.open();
    assert!(screen(&app).contains("○ 3│three"), "{}", screen(&app));
    let _ = sb.press(&mut app, &["j", "j", "enter", "o"]);
    assert_eq!(cli_comments(&sb)["threads"][0]["status"], "open");

    let after = (
        fs::read(&sb.file).unwrap(),
        fs::metadata(&sb.file).unwrap().modified().unwrap(),
    );
    assert_eq!(before, after, "the reviewed file is untouched");
}

const MARKDOWN: &str = "# Title\n\n- item with `code`\n\n```\nfn main() {}\n```\n";

/// Whether the `# Title` on line 1 (screen row 1, below the banner) is bold
/// and the fenced body on line 6 (`fn main() {}`, after the 4-column gutter)
/// is cyan.
fn looks_highlighted(app: &App) -> (bool, bool) {
    let buffer = draw(app);
    let bold = (4..11).all(|x| buffer[(x, 1)].modifier.contains(Modifier::BOLD));
    let cyan = (4..16).all(|x| buffer[(x, 6)].fg == Color::Cyan);
    (bold, cyan)
}

#[test]
fn a_markdown_file_shows_highlighted_and_a_comment_still_quotes_the_raw_line() {
    let sb = sandbox(MARKDOWN);
    let mut app = sb.open();
    assert!(screen(&app).contains("\n  1│# Title"));
    assert_eq!(looks_highlighted(&app), (true, true));

    let flow = sb.press(&mut app, &["enter", "h", "i", "ctrl+s"]);

    assert_eq!(flow, ControlFlow::Continue(()));
    let threads = sb.reviews.view(&sb.file, false).unwrap().threads;
    assert_eq!(threads[0].thread.anchor.quote, "# Title");
    assert_eq!(looks_highlighted(&app), (true, true));
}

#[test]
fn a_text_file_or_no_color_shows_markdown_plain() {
    let text = sandbox_named("plan.txt", MARKDOWN);
    assert_eq!(looks_highlighted(&text.open()), (false, false));

    let no_color = sandbox(MARKDOWN);
    let app = no_color.open_with(false);
    assert!(screen(&app).contains("\n  1│# Title"));
    assert_eq!(looks_highlighted(&app), (false, false));
}

/// The first thread's `(start_line, end_line, quote)` from `ptal comments`.
fn first_anchor(sb: &Sandbox) -> (serde_json::Value, serde_json::Value, serde_json::Value) {
    let json = cli_comments(sb);
    let anchor = &json["threads"][0]["anchor"];
    (
        anchor["start_line"].clone(),
        anchor["end_line"].clone(),
        anchor["quote"].clone(),
    )
}

#[test]
fn a_visual_selection_downward_or_upward_saves_one_thread_on_the_range() {
    for select in [&["j", "v", "j", "j"], &["j", "j", "j", "v", "k", "k"][..]] {
        let sb = sandbox(PLAN);
        let mut app = sb.open();

        let mut keys = select.to_vec();
        keys.extend(["enter", "h", "i", "ctrl+s"]);
        let flow = sb.press(&mut app, &keys);

        assert_eq!(flow, ControlFlow::Continue(()), "{select:?}");
        assert_eq!(app.mode(), &Mode::Normal);
        let json = cli_comments(&sb);
        assert_eq!(json["threads"].as_array().unwrap().len(), 1);
        assert_eq!(json["threads"][0]["comments"][0]["body"], "hi");
        assert_eq!(
            first_anchor(&sb),
            (2.into(), 4.into(), "two\nthree\nfour".into()),
            "{select:?}"
        );
    }
}

#[test]
fn esc_cancels_a_selection_and_nothing_is_written() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();

    assert_eq!(
        sb.press(&mut app, &["v", "j", "esc"]),
        ControlFlow::Continue(())
    );
    assert_eq!(app.mode(), &Mode::Normal);
    assert_eq!(sb.press(&mut app, &["q"]), ControlFlow::Break(()));

    assert!(sb.reviews.view(&sb.file, true).unwrap().threads.is_empty());
    assert!(!sb.data.exists(), "no review data was written");
}

#[test]
fn a_range_overlapping_a_thread_adds_a_second_one_and_both_mark_the_shared_line() {
    let sb = sandbox(PLAN);
    sb.reviews
        .add_thread(&sb.file, 3, 3, "first", "claude")
        .unwrap();
    let mut app = sb.open();

    let flow = sb.press(&mut app, &["j", "v", "j", "j", "enter", "o", "k", "ctrl+s"]);

    assert_eq!(flow, ControlFlow::Continue(()));
    let json = cli_comments(&sb);
    let threads = json["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 2);
    assert_eq!(threads[1]["anchor"]["start_line"], 2);
    assert_eq!(threads[1]["anchor"]["end_line"], 4);
    assert_eq!(app.threads_on(2).len(), 2, "line 3 carries both");
    let marked: Vec<bool> = (0..5).map(|i| app.marker(i).is_some()).collect();
    assert_eq!(marked, [false, true, true, true, false]);
}

#[test]
fn a_comment_of_two_paragraphs_reads_back_the_same_in_the_cli_and_the_panel() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();
    let body = "First para.\n\nSecond para.";

    let flow = sb.press_typing(&mut app, &["j", "j", "enter"], body, &["ctrl+s"]);

    assert_eq!(flow, ControlFlow::Continue(()));
    assert_eq!(cli_comments(&sb)["threads"][0]["comments"][0]["body"], body);
    let mut reopened = sb.open();
    let _ = sb.press(&mut reopened, &["j", "j", "enter"]);
    let panel = screen(&reopened);
    let rows: Vec<&str> = panel.lines().collect();
    let first = rows
        .iter()
        .position(|row| row.contains("First para."))
        .unwrap_or_else(|| panic!("{panel}"));
    assert_eq!(rows[first + 1].replace(['│', ' '], ""), "", "{panel}");
    assert!(rows[first + 2].contains("Second para."), "{panel}");
}

#[test]
fn a_pasted_tab_indented_snippet_saves_with_its_line_breaks_and_tabs() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();
    let _ = sb.press(&mut app, &["j", "j", "enter"]);
    let paste = Event::Paste("make:\n\tcargo build\r\n\tcargo test\n".into());
    let _ = step(&mut app, paste, &sb.reviews, &sb.file, "scott");

    let flow = sb.press(&mut app, &["ctrl+s"]);

    assert_eq!(flow, ControlFlow::Continue(()));
    assert_eq!(
        cli_comments(&sb)["threads"][0]["comments"][0]["body"],
        "make:\n\tcargo build\n\tcargo test"
    );
    let mut reopened = sb.open();
    let _ = sb.press(&mut reopened, &["j", "j", "enter"]);
    let panel = screen(&reopened);
    let column = |text: &str| {
        panel
            .lines()
            .find_map(|row| row.find(text))
            .unwrap_or_else(|| panic!("{text:?} not in {panel}"))
    };
    assert_eq!(column("cargo build"), column("make:") + 4, "{panel}");
    assert_eq!(column("cargo test"), column("make:") + 4, "{panel}");
}

#[test]
fn a_paste_with_esc_and_ctrl_s_in_it_stays_in_the_box_and_writes_nothing() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();
    let _ = sb.press(&mut app, &["enter"]);

    let paste = Event::Paste("a\u{1b}\u{13}\u{1b}b".into());
    let flow = step(&mut app, paste, &sb.reviews, &sb.file, "scott");

    assert_eq!(flow, ControlFlow::Continue(()));
    assert!(
        matches!(app.mode(), Mode::Input { draft, .. } if draft.text() == "ab"),
        "{:?}",
        app.mode()
    );
    assert!(sb.reviews.view(&sb.file, true).unwrap().threads.is_empty());
}

#[test]
fn a_multi_line_reply_lands_last_with_its_newline() {
    let sb = sandbox(PLAN);
    sb.reviews
        .add_thread(&sb.file, 3, 3, "rename?", "claude")
        .unwrap();
    let mut app = sb.open();

    let _ = sb.press_typing(
        &mut app,
        &["j", "j", "enter", "r"],
        "Done.\nSee c2.",
        &["ctrl+s"],
    );

    let json = cli_comments(&sb);
    let comments = json["threads"][0]["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 2);
    assert_eq!(comments[1]["body"], "Done.\nSee c2.");
}

#[test]
fn a_word_inserted_mid_draft_lands_on_its_line() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();

    let _ = sb.press_typing(
        &mut app,
        &["enter"],
        "one\ntwo\nthree",
        &["up", "home", "n", "e", "w", " ", "ctrl+s"],
    );

    let json = cli_comments(&sb);
    assert_eq!(
        json["threads"][0]["comments"][0]["body"],
        "one\nnew two\nthree"
    );
}

#[test]
fn a_failed_save_keeps_the_whole_multi_line_draft() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();
    let text = "first line\n\nthird line";
    let _ = sb.press_typing(&mut app, &["G", "enter"], text, &[]);
    fs::write(&sb.file, "one\ntwo\n").unwrap();

    let flow = sb.press(&mut app, &["ctrl+s"]);

    assert_eq!(flow, ControlFlow::Continue(()));
    assert!(
        matches!(app.mode(), Mode::Input { draft, .. } if draft.text() == text),
        "{:?}",
        app.mode()
    );
    assert_eq!(app.status(), Some("the file changed: look again"));
    assert!(sb.reviews.view(&sb.file, true).unwrap().threads.is_empty());
}

fn reversed_columns(app: &App) -> Vec<(u16, u16)> {
    let buffer = draw(app);
    let mut cells = Vec::new();
    for y in 0..ROWS {
        for x in 0..COLS {
            if buffer[(x, y)].modifier.contains(Modifier::REVERSED) {
                cells.push((x, y));
            }
        }
    }
    cells
}

#[test]
fn searching_moves_live_highlights_wraps_and_clears() {
    let sb = sandbox("alpha\nthe plan\ngamma\nplan b\nomega\n");
    let mut app = sb.open();

    sb.press(&mut app, &["/", "p", "l", "a", "n"]).is_continue();
    assert_eq!(app.cursor(), 1);
    assert_eq!(reversed_columns(&app).len(), 8);

    sb.press(&mut app, &["enter"]).is_continue();
    assert_eq!(app.cursor(), 1);
    sb.press(&mut app, &["n"]).is_continue();
    assert_eq!(app.cursor(), 3);
    sb.press(&mut app, &["n"]).is_continue();
    assert_eq!(app.cursor(), 1);
    assert_eq!(app.status(), Some("search wrapped"));

    sb.press(&mut app, &["esc"]).is_continue();
    assert!(reversed_columns(&app).is_empty());

    sb.press(&mut app, &["G", "/", "z", "z", "z", "esc"])
        .is_continue();
    assert_eq!(app.cursor(), 4);
    assert_eq!(app.mode(), &Mode::Normal);
}

#[test]
fn a_comment_after_a_search_jump_anchors_on_the_line_the_cursor_is_on() {
    let sb = sandbox("alpha\nbeta\ngamma\n");
    let mut app = sb.open();

    sb.press_typing(
        &mut app,
        &["/", "g", "a", "m", "enter", "enter"],
        "note",
        &["ctrl+s"],
    )
    .is_continue();

    let threads = sb.reviews.view(&sb.file, true).unwrap().threads;
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].thread.anchor.start_line, 3);
}

#[test]
fn a_thread_follows_lines_inserted_above_it_and_turns_outdated_when_edited() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();
    let _ = sb.press(&mut app, &["j", "j", "enter", "x", "ctrl+s"]);

    fs::write(&sb.file, "new\nlines\none\ntwo\nthree\nfour\nfive\n").unwrap();
    let mut moved = sb.open();

    let text = screen(&moved);
    assert!(text.contains("● 5│three"), "{text}");
    assert!(text.contains("  3│one"), "{text}");
    assert!(!text.contains("outdated"), "{text}");
    let _ = sb.press(&mut moved, &["G", "k", "k", "enter"]);
    let panel = screen(&moved);
    assert!(panel.contains("c1 open"), "{panel}");
    assert!(!panel.contains("outdated"), "{panel}");

    fs::write(&sb.file, "new\nlines\none\ntwo\nTHREE\nfour\nfive\n").unwrap();
    let mut edited = sb.open();

    let text = screen(&edited);
    assert!(text.contains("● 5│THREE"), "{text}");
    assert_eq!(edited.outdated(), 1);
    let _ = sb.press(&mut edited, &["G", "k", "k", "enter"]);
    let panel = screen(&edited);
    assert!(panel.contains("c1 open · outdated"), "{panel}");
    assert!(panel.contains("> three"), "{panel}");
}

#[test]
fn opening_the_tui_shows_the_review_state_and_the_latest_note() {
    let sb = sandbox(PLAN);
    sb.reviews
        .hand_off(&sb.file, Side::Human, "scott", Some("Over to you"))
        .unwrap();

    let app = sb.open();

    let top = screen(&app).lines().next().unwrap().to_string();
    assert!(
        top.starts_with("agent's turn · scott: Over to you"),
        "{top}"
    );
    assert!(top.trim_end().ends_with("C:close"), "{top}");
}

/// The banner: the screen's top row, trailing spaces trimmed.
fn banner(app: &App) -> String {
    screen(app).lines().next().unwrap().trim_end().to_string()
}

/// The footer: the screen's last row, trailing spaces trimmed.
fn footer(app: &App) -> String {
    screen(app).lines().last().unwrap().trim_end().to_string()
}

#[test]
fn the_human_hands_off_and_the_agent_hands_back_with_a_note() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();
    assert!(banner(&app).starts_with("your turn"), "{}", banner(&app));

    let _ = sb.press_typing(&mut app, &["H"], "Over to you", &["ctrl+s"]);

    assert_eq!(app.mode(), &Mode::Normal);
    assert!(
        banner(&app).starts_with("agent's turn · scott: Over to you"),
        "{}",
        banner(&app)
    );
    assert!(footer(&app).starts_with("handed off"), "{}", footer(&app));
    let review = &cli_comments(&sb)["review"];
    assert_eq!(review["turn"], "agent");
    assert_eq!(review["latest"]["side"], "human");

    sb.reviews
        .hand_off(&sb.file, Side::Agent, "claude", Some("Revised"))
        .unwrap();
    let _ = sb.press_typing(&mut app, &["enter"], "hi", &["ctrl+s"]);

    assert!(
        banner(&app).starts_with("your turn · claude: Revised"),
        "a write re-reads the state: {}",
        banner(&app)
    );
    let reloaded = sb.open();
    assert_eq!(
        banner(&reloaded),
        banner(&app),
        "the state survives a restart"
    );
}

#[test]
fn a_hand_off_lists_the_threads_still_waiting_on_you() {
    let sb = sandbox(PLAN);
    sb.reviews
        .add_thread(&sb.file, 1, 1, "?", "claude")
        .unwrap();
    sb.reviews
        .add_thread(&sb.file, 2, 2, "?", "claude")
        .unwrap();
    let mut app = sb.open();

    let _ = sb.press(&mut app, &["H", "ctrl+s"]);

    assert!(
        footer(&app).starts_with("handed off · waiting on you: c1, c2"),
        "{}",
        footer(&app)
    );
}

#[test]
fn a_hand_off_out_of_turn_is_refused_and_keeps_the_draft() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();
    let _ = sb.press(&mut app, &["H", "ctrl+s"]);
    let before = fs::read(review_json(&sb)).unwrap();

    let _ = sb.press_typing(&mut app, &["H"], "again", &["ctrl+s"]);

    assert!(
        matches!(app.mode(), Mode::Input { draft, target: Target::HandOff, .. } if draft.text() == "again"),
        "{:?}",
        app.mode()
    );
    assert!(screen(&app).contains("not your turn"), "{}", screen(&app));
    assert_eq!(fs::read(review_json(&sb)).unwrap(), before);
}

#[test]
fn the_human_closes_with_a_verdict_and_reopens() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();

    let _ = sb.press_typing(&mut app, &["C", "tab"], "Ship it", &["ctrl+s"]);

    assert!(
        banner(&app).starts_with("closed: approved · scott: Ship it"),
        "{}",
        banner(&app)
    );
    let review = &cli_comments(&sb)["review"];
    assert_eq!(review["verdict"], "approved");
    assert_eq!(review["latest"]["note"], "Ship it");

    let _ = sb.press(&mut app, &["O"]);

    assert!(banner(&app).starts_with("your turn"), "{}", banner(&app));
    assert_eq!(cli_comments(&sb)["review"]["turn"], "human");
}

#[test]
fn a_close_without_a_verdict_shows_why_and_writes_nothing() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();

    let _ = sb.press_typing(&mut app, &["C"], "hm", &["ctrl+s"]);

    assert!(
        matches!(app.mode(), Mode::Input { draft, .. } if draft.text() == "hm"),
        "{:?}",
        app.mode()
    );
    assert!(screen(&app).contains("needs a verdict"), "{}", screen(&app));
    assert!(!review_json(&sb).exists());
}

#[test]
fn approving_with_open_threads_asks_to_confirm_first() {
    let sb = sandbox(PLAN);
    sb.reviews
        .add_thread(&sb.file, 1, 1, "?", "claude")
        .unwrap();
    let mut app = sb.open();

    let _ = sb.press(&mut app, &["C", "tab", "ctrl+s"]);

    assert!(
        screen(&app).contains("1 open thread stays open: ctrl+s again to approve"),
        "{}",
        screen(&app)
    );
    assert_eq!(cli_comments(&sb)["review"]["turn"], "human");
    let _ = sb.press(&mut app, &["ctrl+s"]);
    assert_eq!(cli_comments(&sb)["review"]["verdict"], "approved");
    assert_eq!(cli_comments(&sb)["threads"].as_array().unwrap().len(), 1);
}

#[test]
fn reopening_an_active_review_says_it_is_not_closed() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();

    let _ = sb.press(&mut app, &["O"]);

    assert!(
        footer(&app).starts_with("review is not closed"),
        "{}",
        footer(&app)
    );
    assert!(!review_json(&sb).exists());
}

/// Where the sandbox's `review.json` is, written or not.
fn review_json(sb: &Sandbox) -> PathBuf {
    Store::new(&sb.data)
        .review_dir(&sb.file)
        .unwrap()
        .join("review.json")
}

/// The change glyph in the gutter of each file line (column 1, below the
/// banner).
fn change_glyphs(app: &App) -> Vec<String> {
    let buffer = draw(app);
    (0..app.lines().len())
        .map(|line| {
            let y = u16::try_from(line).unwrap() + 1;
            buffer[(1, y)].symbol().to_string()
        })
        .collect()
}

#[test]
fn reopening_after_the_agent_edits_marks_what_changed_since_the_hand_off() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();
    let _ = sb.press(&mut app, &["H", "ctrl+s"]);
    // One line inserted, one edited, the last one deleted.
    fs::write(&sb.file, "one\nnew\ntwo\nTHREE\nfour\n").unwrap();
    sb.reviews
        .hand_off(&sb.file, Side::Agent, "claude", Some("Revised"))
        .unwrap();

    let mut app = sb.open();

    assert_eq!(change_glyphs(&app), [" ", "┃", " ", "┃", "-"]);
    assert!(screen(&app).contains("3 changes"), "{}", screen(&app));

    let _ = sb.press(&mut app, &["H", "ctrl+s"]);
    assert_eq!(change_glyphs(&app), [" "; 5], "a hand-off is a new look");
    assert!(!screen(&app).contains("change"));
    assert_eq!(change_glyphs(&sb.open()), [" "; 5]);
}

#[test]
fn the_first_open_of_a_review_marks_nothing() {
    let sb = sandbox(PLAN);

    let app = sb.open();

    assert_eq!(change_glyphs(&app), [" "; 5]);
    assert!(!screen(&app).contains("change"));
}

// --- live refresh ---

/// A second handle on the same review: the agent, through the library.
fn agent(sb: &Sandbox) -> Reviews<SystemClock> {
    Reviews::new(Store::new(&sb.data))
}

fn draft_text(app: &App) -> Option<String> {
    match app.mode() {
        Mode::Input { draft, .. } => Some(draft.text().to_string()),
        _ => None,
    }
}

#[test]
fn the_agents_writes_appear_on_refresh_with_the_cursor_and_draft_kept() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();
    let mut watch = Watch::default();
    let _ = sb.press_typing(&mut app, &["j", "enter"], "Why?", &["ctrl+s"]);
    let _ = sb.press_typing(&mut app, &["j", "j", "enter"], "half", &[]);
    assert_eq!(app.lines()[app.cursor()], "four");

    let claude = agent(&sb);
    claude.reply(&sb.file, "c1", "Because.", "claude").unwrap();
    claude
        .add_thread(&sb.file, 5, 5, "And this?", "claude")
        .unwrap();
    claude.resolve(&sb.file, "c1", "claude", None).unwrap();
    fs::write(&sb.file, "zero\none\ntwo\nthree\nfour\nfive\n").unwrap();
    assert!(refresh(&mut app, &sb.reviews, &sb.file, &mut watch));

    assert_eq!(app.lines()[0], "zero");
    assert_eq!(
        app.lines()[app.cursor()],
        "four",
        "the cursor kept its text"
    );
    assert_eq!(draft_text(&app).as_deref(), Some("half"));
    let rendered = screen(&app);
    assert!(
        rendered.contains("○ 3│two"),
        "c1 resolved, moved down:\n{rendered}"
    );
    assert!(
        rendered.contains("◆ 6│five"),
        "the agent's thread:\n{rendered}"
    );

    let _ = sb.press(&mut app, &["ctrl+s"]);
    assert_eq!(app.status(), Some("added c4"));
    let threads = sb.reviews.view(&sb.file, true).unwrap().threads;
    let c4 = threads.iter().find(|t| t.thread.id == "c4").unwrap();
    assert_eq!(c4.thread.anchor.quote, "four", "saved on the line shown");
}

#[test]
fn a_hand_back_through_the_cli_flips_the_banner_on_refresh() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();
    let mut watch = Watch::default();
    let _ = sb.press(&mut app, &["H", "ctrl+s"]);
    assert!(banner(&app).starts_with("agent's turn"), "{}", banner(&app));
    let bytes = fs::read(review_json(&sb)).unwrap();

    let out = sb
        .command(&["handoff", sb.file.to_str().unwrap(), "--as", "claude"])
        .args(["--note", "Revised"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let handed = fs::read(review_json(&sb)).unwrap();
    assert_ne!(handed, bytes);

    assert!(refresh(&mut app, &sb.reviews, &sb.file, &mut watch));

    assert!(
        banner(&app).starts_with("your turn · claude: Revised"),
        "{}",
        banner(&app)
    );
    assert_eq!(fs::read(review_json(&sb)).unwrap(), handed, "no TUI write");
}

#[test]
fn nothing_changed_means_no_refresh_and_a_refresh_never_writes() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();
    let mut watch = Watch::default();
    let _ = sb.press_typing(&mut app, &["enter"], "hi", &["ctrl+s"]);
    let bytes = fs::read(review_json(&sb)).unwrap();

    assert!(
        refresh(&mut app, &sb.reviews, &sb.file, &mut watch),
        "first tick"
    );
    let before = app.clone();
    for _ in 0..3 {
        assert!(!refresh(&mut app, &sb.reviews, &sb.file, &mut watch));
    }

    assert_eq!(screen(&app), screen(&before));
    assert_eq!(fs::read(review_json(&sb)).unwrap(), bytes);
    fs::write(&sb.file, "ONE\ntwo\n").unwrap();
    assert!(refresh(&mut app, &sb.reviews, &sb.file, &mut watch));
    assert_eq!(fs::read(review_json(&sb)).unwrap(), bytes);
}

#[test]
fn a_hand_off_against_an_unseen_edit_is_refused_then_hands_off_what_is_shown() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();
    let _ = sb.press_typing(&mut app, &["H"], "Done", &[]);
    fs::write(&sb.file, "one\nTWO\nthree\nfour\nfive\n").unwrap();

    let _ = sb.press(&mut app, &["ctrl+s"]);

    assert_eq!(app.status(), Some("the file changed: look again"));
    assert_eq!(draft_text(&app).as_deref(), Some("Done"));
    assert_eq!(app.lines()[1], "TWO", "the screen refreshed");
    assert!(!review_json(&sb).exists(), "nothing written");

    let _ = sb.press(&mut app, &["ctrl+s"]);

    assert!(
        banner(&app).starts_with("agent's turn · scott: Done"),
        "{}",
        banner(&app)
    );
    let review = &cli_comments(&sb)["review"];
    assert_eq!(review["latest"]["revision"], "r1");
    let shown = cli_comments(&sb)["revision"].clone();
    assert_eq!(shown, "r1", "the last look is the content shown");
}

#[test]
fn a_close_against_an_unseen_edit_is_refused_and_keeps_its_verdict() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();
    let _ = sb.press_typing(&mut app, &["C", "tab"], "Ship", &[]);
    fs::write(&sb.file, "one\n").unwrap();

    let _ = sb.press(&mut app, &["ctrl+s"]);

    assert_eq!(app.status(), Some("the file changed: look again"));
    assert!(matches!(
        app.mode(),
        Mode::Input { target: Target::Close { verdict: Some(_), .. }, draft, .. }
            if draft.text() == "Ship"
    ));
    let _ = sb.press(&mut app, &["ctrl+s"]);
    assert!(
        banner(&app).starts_with("closed: approved"),
        "{}",
        banner(&app)
    );
}

#[test]
fn a_refresh_that_cannot_read_leaves_the_screen_as_it_was() {
    let sb = sandbox(PLAN);
    let mut app = sb.open();
    let mut watch = Watch::default();
    let before = screen(&app);

    fs::remove_file(&sb.file).unwrap();

    assert!(!refresh(&mut app, &sb.reviews, &sb.file, &mut watch));
    assert_eq!(screen(&app), before);
    fs::write(&sb.file, "back\n").unwrap();
    assert!(refresh(&mut app, &sb.reviews, &sb.file, &mut watch));
    assert_eq!(app.lines(), ["back"]);
}

#[test]
fn the_tui_and_cli_processes_writing_at_once_lose_nothing() {
    const ROUNDS: usize = 8;
    let sb = sandbox(PLAN);
    sb.reviews
        .add_thread(&sb.file, 1, 1, "Start", "scott")
        .unwrap();
    let mut app = sb.open();
    let mut watch = Watch::default();

    std::thread::scope(|s| {
        s.spawn(|| {
            let file = sb.file.to_str().unwrap();
            for n in 0..ROUNDS {
                let body = format!("cli {n}");
                let out = sb
                    .command(&["reply", file, "c1", &body, "--as", "claude"])
                    .output()
                    .unwrap();
                assert!(
                    out.status.success(),
                    "{}",
                    String::from_utf8_lossy(&out.stderr)
                );
                // Atomically, as editors save: the TUI never reads half a file.
                let temp = sb.file.with_extension("tmp");
                fs::write(&temp, format!("{PLAN}edit {n}\n")).unwrap();
                fs::rename(&temp, &sb.file).unwrap();
            }
        });
        for n in 0..ROUNDS {
            let _ = sb.press_typing(&mut app, &["G", "v", "enter"], &format!("tui {n}"), &[]);
            loop {
                let _ = sb.press(&mut app, &["ctrl+s"]);
                match app.status() {
                    Some(status) if status.starts_with("added") => break,
                    Some("the file changed: look again") => continue,
                    other => panic!("unexpected {other:?}"),
                }
            }
            refresh(&mut app, &sb.reviews, &sb.file, &mut watch);
        }
    });

    let json = fs::read_to_string(review_json(&sb)).unwrap();
    let review: ptal::model::Review = serde_json::from_str(&json).unwrap();
    let bodies: Vec<&str> = review
        .threads
        .iter()
        .flat_map(|t| &t.comments)
        .map(|c| c.body.as_str())
        .collect();
    for n in 0..ROUNDS {
        for body in [format!("cli {n}"), format!("tui {n}")] {
            let count = bodies.iter().filter(|b| **b == body).count();
            assert_eq!(count, 1, "{body}: {bodies:?}");
        }
    }
    let ids: Vec<&str> = review
        .threads
        .iter()
        .flat_map(|t| &t.comments)
        .map(|c| c.id.as_str())
        .collect();
    let unique: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(unique.len(), ids.len(), "{ids:?}");
    assert_eq!(ids.len(), 1 + 2 * ROUNDS);
    let store = Store::new(&sb.data);
    for revision in &review.revisions {
        let snapshot = store.load_revision(&sb.file, &revision.sha256).unwrap();
        assert!(snapshot.is_some(), "{} has no snapshot", revision.id);
    }
}

#[test]
fn a_refresh_that_keeps_failing_says_so_once() {
    let sb = sandbox(PLAN);
    sb.reviews
        .add_thread(&sb.file, 1, 1, "Hmm", "scott")
        .unwrap();
    let mut app = sb.open();
    let mut watch = Watch::default();
    let saved = fs::read(review_json(&sb)).unwrap();
    fs::write(review_json(&sb), "{").unwrap();

    for _ in 1..ptal::tui::REFRESH_FAILURES_SHOWN {
        assert!(!refresh(&mut app, &sb.reviews, &sb.file, &mut watch));
        assert_eq!(app.status(), None, "a brief failure is not shown");
    }
    assert!(!refresh(&mut app, &sb.reviews, &sb.file, &mut watch));
    let status = app.status().unwrap().to_string();
    assert!(
        status.starts_with("can't refresh: corrupt review file"),
        "{status}"
    );
    let _ = sb.press(&mut app, &["j"]);
    for _ in 0..ptal::tui::REFRESH_FAILURES_SHOWN {
        refresh(&mut app, &sb.reviews, &sb.file, &mut watch);
    }
    assert_eq!(app.status(), None, "said once per failing run");

    fs::write(review_json(&sb), saved).unwrap();
    assert!(refresh(&mut app, &sb.reviews, &sb.file, &mut watch));
}

#[test]
fn enhanced_enter_saves_a_comment_and_modified_enter_inserts_a_newline() {
    let sb = sandbox(PLAN);
    let mut app = sb.open_with_enter(true, EnterKeys::Save);

    let flow = sb.press(&mut app, &["j", "j", "enter"]);
    assert_eq!(flow, ControlFlow::Continue(()));
    let _ = sb.press_typing(&mut app, &[], "first", &["shift+enter"]);
    let _ = sb.press_typing(&mut app, &[], "second", &["alt+enter"]);
    let flow = sb.press_typing(&mut app, &[], "third", &["enter", "q"]);

    assert_eq!(flow, ControlFlow::Break(()));
    let threads = sb.reviews.view(&sb.file, false).unwrap().threads;
    assert_eq!(threads.len(), 1);
    let thread = &threads[0].thread;
    assert_eq!((thread.anchor.start_line, thread.anchor.end_line), (3, 3));
    assert_eq!(thread.comments[0].body, "first\nsecond\nthird");
}
