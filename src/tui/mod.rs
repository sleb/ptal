//! The human-facing terminal UI: a read-only file view where the human
//! comments on lines, answers threads in a panel, hands off and closes the
//! review, and sees the agent's writes through live refresh.
//!
//! Depends on [`crate::review`] and [`crate::model`] (and the crate-wide
//! [`crate::error`]), never on `store`.
//! [`app`] is the pure state machine, [`draft`] the pure comment editor,
//! [`panel`] the pure thread layout, [`keys`] the help listing,
//! [`wrap`] the pure line wrapping, [`table`] the pure table layout,
//! [`highlight`] the pure markdown styling, [`search`] the pure text search,
//! [`mod@render`] the pure drawing; this module is the driver that performs
//! the effects `update` asks for.

pub mod app;
pub mod draft;
pub use app::EnterKeys;
pub mod highlight;
pub mod keys;
pub mod panel;
pub mod render;
pub mod search;
pub mod table;
pub mod wrap;

#[cfg(test)]
mod test_support;

use std::io::{self, Write};
use std::ops::ControlFlow;
use std::panic;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event as TermEvent,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
    supports_keyboard_enhancement,
};

use crate::error::{Error, Result};
use crate::model::{Side, Thread};
use crate::review::{Clock, POLL_INTERVAL, ReviewStatus, Reviews, Stamp, ThreadWrite, View};

use app::{App, Effect, Event, update};
use render::render;

/// The requested comment-box enter-key preference, before terminal detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnterPreference {
    /// Use enhanced keys when the terminal supports them; legacy keys otherwise.
    Auto,
    /// Always use enhanced keys: `enter` saves, modified enter starts a new line.
    Save,
    /// Always use legacy keys: `enter` starts a new line, `ctrl+s` saves.
    Newline,
}

impl EnterPreference {
    /// Parse one of `auto`, `save` or `newline`, trimming outer whitespace.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "auto" => Some(Self::Auto),
            "save" => Some(Self::Save),
            "newline" => Some(Self::Newline),
            _ => None,
        }
    }

    /// Resolve to the effective [`EnterKeys`], asking `supports_enhanced`
    /// only for [`EnterPreference::Auto`].
    pub fn resolve(self, supports_enhanced: impl FnOnce() -> bool) -> EnterKeys {
        match self {
            Self::Auto => {
                if supports_enhanced() {
                    EnterKeys::Save
                } else {
                    EnterKeys::Newline
                }
            }
            Self::Save => EnterKeys::Save,
            Self::Newline => EnterKeys::Newline,
        }
    }
}

/// Resolve `preference` against the terminal, querying its keyboard
/// enhancement support only for [`EnterPreference::Auto`]. A query error or
/// timeout counts as unsupported.
#[must_use]
pub fn resolve_enter_keys(preference: EnterPreference) -> EnterKeys {
    preference.resolve(|| supports_keyboard_enhancement().unwrap_or(false))
}

/// Read `file`, all its threads (resolved ones included), the review's
/// state and what changed since the human's last look, as one [`View`].
///
/// Loading is split from [`open`] so that a missing file is reported before
/// the terminal is queried or touched.
///
/// # Errors
/// [`crate::Error::FileUnreadable`] plus any store error.
pub fn load<C: Clock>(reviews: &Reviews<C>, file: &Path) -> Result<View> {
    // One read: the lines shown are the ones the threads are mapped to.
    reviews.view(file, true)
}

/// A fresh [`App`] over `view` of `file` on a terminal of `size` (cols,
/// rows), its markdown structure highlighted when `file` is markdown
/// ([`highlight::is_markdown`]) and `color` is wanted, with the comment box's
/// enter key behaving as `enter_keys` says.
#[must_use]
pub fn open(
    view: View,
    file: &Path,
    author: &str,
    size: (u16, u16),
    color: bool,
    enter_keys: EnterKeys,
) -> App {
    App::open(view, author, size)
        .labeled(file.display().to_string())
        .highlighted(color && highlight::is_markdown(file))
        .with_enter_keys(enter_keys)
}

/// Terminal (columns, rows), for sizing [`open`] before the
/// session starts.
///
/// # Errors
/// The size could not be queried (there is no terminal).
pub fn terminal_size() -> io::Result<(u16, u16)> {
    ratatui::crossterm::terminal::size()
}

/// Put the terminal into TUI mode: raw input on the alternate screen, with
/// bracketed paste so a paste arrives as one [`TermEvent::Paste`], and the
/// kitty keyboard protocol when `enhanced` says modified keys are needed.
/// Returns whether the keyboard enhancement flags were pushed.
fn enter_terminal(enhanced: bool) -> io::Result<bool> {
    enable_raw_mode()?;
    enter_screen(&mut io::stdout(), enhanced)
}

/// The escape sequences of [`enter_terminal`]: switch to the alternate
/// screen, turn bracketed paste on and, when `enhanced`, ask for the kitty
/// keyboard protocol's disambiguated keys. Bracketed paste and keyboard
/// enhancement are best-effort: a terminal without either still runs, and
/// legacy keys still work. Returns whether the enhancement flags were
/// pushed, so restore pops only what was pushed.
fn enter_screen(out: &mut impl Write, enhanced: bool) -> io::Result<bool> {
    execute!(out, EnterAlternateScreen)?;
    let _ = execute!(out, EnableBracketedPaste);
    let pushed = enhanced
        && execute!(
            out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )
        .is_ok();
    Ok(pushed)
}

/// Undo [`enter_terminal`]. Idempotent and infallible: it runs from `Drop`
/// and from the panic hook, where there is nobody to report to.
fn restore_terminal(pushed: bool) {
    leave_screen(&mut io::stdout(), pushed);
    let _ = disable_raw_mode();
}

/// Undo [`enter_screen`], in reverse: pop keyboard enhancement flags if
/// they were pushed, bracketed paste off, then back to the normal screen.
/// Each step is tried even if the one before failed.
fn leave_screen(out: &mut impl Write, pushed: bool) {
    if pushed {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    let _ = execute!(out, DisableBracketedPaste);
    let _ = execute!(out, LeaveAlternateScreen);
}

/// Holds the terminal in TUI mode and puts it back on drop, whether the
/// scope ends normally, by `?`, or by unwinding.
///
/// `enter` and `restore` are injected so the guard is testable without a
/// terminal.
#[derive(Debug)]
pub struct TerminalSession<R: Fn()> {
    restore: R,
}

impl<R: Fn()> TerminalSession<R> {
    /// Run `enter`, and arrange for `restore` to run when the session ends.
    /// If `enter` fails part-way, `restore` runs before the error returns.
    ///
    /// # Errors
    /// Whatever `enter` returns.
    pub fn new(enter: impl FnOnce() -> io::Result<()>, restore: R) -> io::Result<Self> {
        match enter() {
            Ok(()) => Ok(Self { restore }),
            Err(error) => {
                restore();
                Err(error)
            }
        }
    }
}

impl<R: Fn()> Drop for TerminalSession<R> {
    fn drop(&mut self) {
        (self.restore)();
    }
}

/// Make panics restore the terminal before the message is printed, so it
/// lands on the normal screen. The previous hook still runs afterwards.
pub fn install_restore_hook(restore: impl Fn() + Send + Sync + 'static) {
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        restore();
        previous(info);
    }));
}

/// Run the interactive session on the real terminal until the user quits.
///
/// `app` comes from [`load`] and [`open`]. All of ptal's writes go through `reviews`.
///
/// # Errors
/// The terminal could not be set up, drawn to, or read from.
pub fn run<C: Clock>(
    mut app: App,
    reviews: &Reviews<C>,
    file: &Path,
    author: &str,
) -> io::Result<()> {
    let enhanced = app.enter_keys() == EnterKeys::Save;
    let pushed = Arc::new(AtomicBool::new(false));
    let hook_pushed = Arc::clone(&pushed);
    install_restore_hook(move || restore_terminal(hook_pushed.load(Ordering::Relaxed)));
    let enter_pushed = Arc::clone(&pushed);
    let restore_pushed = Arc::clone(&pushed);
    let _session = TerminalSession::new(
        move || {
            let did = enter_terminal(enhanced)?;
            enter_pushed.store(did, Ordering::Relaxed);
            Ok(())
        },
        move || restore_terminal(restore_pushed.load(Ordering::Relaxed)),
    )?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let mut watch = Watch::default();
    let mut next_check = Instant::now();
    let mut dirty = true;
    loop {
        if dirty {
            terminal.draw(|frame| render(&app, frame))?;
            dirty = false;
        }
        // Wait for a key only until the next check is due, and check
        // whether or not keys arrived, so fast typing can't starve it.
        if event::poll(next_check.saturating_duration_since(Instant::now()))? {
            let event = match event::read()? {
                TermEvent::Key(key) => Some(Event::Key(key)),
                TermEvent::Resize(width, height) => Some(Event::Resize(width, height)),
                TermEvent::Paste(text) => Some(Event::Paste(text)),
                _ => None,
            };
            if let Some(event) = event {
                if step(&mut app, event, reviews, file, author).is_break() {
                    return Ok(());
                }
                dirty = true;
            }
        }
        if Instant::now() >= next_check {
            let before = app.status().map(String::from);
            // Redraw only when the check changed what is shown.
            dirty |=
                refresh(&mut app, reviews, file, &mut watch) || app.status() != before.as_deref();
            next_check = Instant::now() + POLL_INTERVAL;
        }
    }
}

/// How many checks in a row [`refresh`] lets fail silently before it says
/// so in the footer: about a second, so an editor's save that briefly
/// removes the file is never reported, but a corrupt review is.
pub const REFRESH_FAILURES_SHOWN: u32 = 4;

/// What [`refresh`] last saw on disk.
#[derive(Debug, Clone, Default)]
pub struct Watch {
    /// The stamp of the last re-read; `None` before the first, so the first
    /// check always re-reads.
    stamp: Option<Stamp>,
    /// Checks that failed since the last one that read.
    failures: u32,
}

/// Show the other side's writes: when the file or its review changed on
/// disk since the last check ([`Reviews::stamp`]), re-read them into `app`
/// as [`Event::Refreshed`]. Returns whether it did.
///
/// Only reads. A check that can't read (the file briefly missing while an
/// editor saves it) leaves the screen as it was, to try again next time;
/// once [`REFRESH_FAILURES_SHOWN`] checks in a row have failed, the footer
/// says why ([`Event::RefreshFailed`]), once per run of failures.
pub fn refresh<C: Clock>(
    app: &mut App,
    reviews: &Reviews<C>,
    file: &Path,
    watch: &mut Watch,
) -> bool {
    let read = reviews.stamp(file).and_then(|stamp| {
        if watch.stamp.as_ref() == Some(&stamp) {
            Ok(None)
        } else {
            reviews.view(file, true).map(|view| Some((stamp, view)))
        }
    });
    match read {
        Ok(None) => {
            watch.failures = 0;
            false
        }
        Ok(Some((stamp, view))) => {
            watch.failures = 0;
            update(app, Event::Refreshed(view));
            watch.stamp = Some(stamp);
            true
        }
        Err(error) => {
            watch.failures = watch.failures.saturating_add(1);
            if watch.failures == REFRESH_FAILURES_SHOWN {
                update(app, Event::RefreshFailed(format!("can't refresh: {error}")));
            }
            false
        }
    }
}

/// Feed one event to `app` and perform whatever it asks for. This is the
/// only place effects happen: all writes go through `reviews`, then the
/// threads and the review's state are re-read so the screen shows what is
/// on disk. The TUI writes as the human side.
///
/// A new thread, a hand-off and a close are made against the content on
/// screen ([`Reviews::against`] with [`App::seen`]): if the file changed
/// since, the write is refused, the draft is kept, and the screen is
/// refreshed at once so the next save is made against what is shown.
///
/// Returns [`ControlFlow::Break`] when the user quit.
pub fn step<C: Clock>(
    app: &mut App,
    event: Event,
    reviews: &Reviews<C>,
    file: &Path,
    author: &str,
) -> ControlFlow<()> {
    match update(app, event) {
        None => ControlFlow::Continue(()),
        Some(Effect::Quit) => ControlFlow::Break(()),
        Some(Effect::Add { start, end, body }) => {
            let seen = app.seen().to_string();
            let written = reviews
                .against(&seen)
                .add_thread(file, start, end, &body, author);
            answer(app, reviews, file, ThreadWrite::Added, written)
        }
        Some(Effect::Reply { id, body }) => {
            let written = reviews.reply(file, &id, &body, author);
            answer(app, reviews, file, ThreadWrite::Replied, written)
        }
        Some(Effect::Resolve { id }) => {
            let written = reviews.resolve(file, &id, author, None);
            answer(app, reviews, file, ThreadWrite::Resolved, written)
        }
        Some(Effect::Reopen { id }) => {
            let written = reviews.reopen(file, &id, author, None);
            answer(app, reviews, file, ThreadWrite::Reopened, written)
        }
        Some(Effect::HandOff { note }) => {
            let seen = app.seen().to_string();
            let written = reviews
                .against(&seen)
                .hand_off(file, Side::Human, author, note.as_deref())
                .map(|handed| {
                    let message = match handed.waiting.as_slice() {
                        [] => "handed off".to_string(),
                        waiting => format!("handed off · waiting on you: {}", waiting.join(", ")),
                    };
                    (message, handed.review)
                });
            answer_review(app, reviews, file, written)
        }
        Some(Effect::Close { verdict, note }) => {
            let seen = app.seen().to_string();
            let written = reviews
                .against(&seen)
                .close(file, author, verdict, note.as_deref())
                .map(|review| ("closed".to_string(), review));
            answer_review(app, reviews, file, written)
        }
        Some(Effect::ReopenReview) => {
            let written = reviews
                .reopen_review(file, Side::Human, author, None)
                .map(|review| ("reopened".to_string(), review));
            answer_review(app, reviews, file, written)
        }
    }
}

/// The threads, the review's state and the changes since the last look of
/// `file` as they are on disk, for the screen after a write.
///
/// The write is already stored when the re-read runs; if the re-read fails
/// the screen loses its markers rather than offering a retry that would
/// duplicate the comment, and keeps the `current` review state rather than
/// showing a fresh review's.
fn reread<C: Clock>(reviews: &Reviews<C>, file: &Path, app: &App, current: &ReviewStatus) -> View {
    reviews.view(file, true).unwrap_or_else(|_| View {
        lines: app.lines().to_vec(),
        sha256: app.seen().to_string(),
        review: current.clone(),
        ..View::default()
    })
}

/// Turn the result of a write into the event that tells `app` about it,
/// with the view [`reread`].
fn answer<C: Clock>(
    app: &mut App,
    reviews: &Reviews<C>,
    file: &Path,
    done: ThreadWrite,
    written: Result<Thread>,
) -> ControlFlow<()> {
    let event = match written {
        Ok(thread) => Event::Saved {
            id: thread.id,
            done,
            view: reread(reviews, file, app, app.review()),
        },
        Err(error) => return failed(app, reviews, file, &error),
    };
    update(app, event);
    ControlFlow::Continue(())
}

/// Show a failed write. When it was refused because the file changed under
/// the screen, re-read it first, so the message sits over what is now on
/// disk and the next save is made against it.
fn failed<C: Clock>(
    app: &mut App,
    reviews: &Reviews<C>,
    file: &Path,
    error: &Error,
) -> ControlFlow<()> {
    if let Error::FileChanged = error
        && let Ok(view) = reviews.view(file, true)
    {
        update(app, Event::Refreshed(view));
    }
    update(app, Event::SaveFailed(error.to_string()));
    ControlFlow::Continue(())
}

/// Turn the result of a hand-off, close or reopen (the footer message and
/// the state the write left) into the event that tells `app` about it,
/// with the view [`reread`] as [`answer`] does; if the re-read fails, the
/// state is the write's own.
fn answer_review<C: Clock>(
    app: &mut App,
    reviews: &Reviews<C>,
    file: &Path,
    written: Result<(String, ReviewStatus)>,
) -> ControlFlow<()> {
    let event = match written {
        Ok((message, written)) => Event::ReviewSaved {
            message,
            view: reread(reviews, file, app, &written),
        },
        Err(error) => return failed(app, reviews, file, &error),
    };
    update(app, event);
    ControlFlow::Continue(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io;

    use ratatui::style::Modifier;

    /// Whether `path`, opened with `color`, shows its `# Title` bold.
    fn heading_is_bold(path: &str, color: bool) -> bool {
        let view = View {
            lines: vec!["# Title".into()],
            ..View::default()
        };
        let app = open(
            view,
            Path::new(path),
            "scott",
            (40, 5),
            color,
            EnterKeys::Newline,
        );
        let row = &app.screen_rows()[0].text;
        row.spans.iter().all(|span| {
            row.style
                .patch(span.style)
                .add_modifier
                .contains(Modifier::BOLD)
        })
    }

    #[test]
    fn enter_preference_parses_auto_save_and_newline_only() {
        assert_eq!(EnterPreference::parse("auto"), Some(EnterPreference::Auto));
        assert_eq!(EnterPreference::parse("save"), Some(EnterPreference::Save));
        assert_eq!(
            EnterPreference::parse("newline"),
            Some(EnterPreference::Newline)
        );
        for bad in ["", " ", "SAVE", "legacy", "enter"] {
            assert_eq!(EnterPreference::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn enter_preference_auto_queries_once_and_overrides_skip_the_query() {
        let calls = Cell::new(0);
        let detect = |answer| {
            calls.set(calls.get() + 1);
            answer
        };
        assert_eq!(
            EnterPreference::Auto.resolve(|| detect(true)),
            EnterKeys::Save
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(
            EnterPreference::Auto.resolve(|| detect(false)),
            EnterKeys::Newline
        );
        assert_eq!(calls.get(), 2);

        for (preference, expected) in [
            (EnterPreference::Save, EnterKeys::Save),
            (EnterPreference::Newline, EnterKeys::Newline),
        ] {
            let before = calls.get();
            let resolved = preference.resolve(|| {
                calls.set(calls.get() + 1);
                true
            });
            assert_eq!(resolved, expected);
            assert_eq!(calls.get(), before, "{preference:?} did not query");
        }
    }

    #[test]
    fn a_markdown_file_is_highlighted_only_when_color_is_wanted() {
        assert!(heading_is_bold("plan.md", true));
        assert!(!heading_is_bold("plan.md", false));
        assert!(!heading_is_bold("plan.txt", true));
    }

    /// Where `needle` first occurs in `bytes`.
    fn find(bytes: &[u8], needle: &[u8]) -> Option<usize> {
        bytes.windows(needle.len()).position(|w| w == needle)
    }

    #[test]
    fn entering_the_screen_switches_to_the_alternate_screen_and_bracketed_paste() {
        let mut out = Vec::new();

        assert!(!enter_screen(&mut out, false).unwrap());

        assert!(find(&out, b"\x1b[?1049h").is_some(), "{out:?}");
        assert!(find(&out, b"\x1b[?2004h").is_some(), "{out:?}");
        assert!(find(&out, b"\x1b[>1u").is_none(), "{out:?}");
    }

    #[test]
    fn entering_the_screen_with_enhanced_keys_pushes_disambiguate_flags() {
        let mut out = Vec::new();

        assert!(enter_screen(&mut out, true).unwrap());

        assert!(find(&out, b"\x1b[?1049h").is_some(), "{out:?}");
        assert!(find(&out, b"\x1b[?2004h").is_some(), "{out:?}");
        assert!(find(&out, b"\x1b[>1u").is_some(), "{out:?}");
    }

    /// A terminal that takes everything but the bracketed-paste sequences.
    #[derive(Default)]
    struct NoPaste(Vec<u8>);

    impl Write for NoPaste {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if find(buf, b"?2004").is_some() {
                return Err(io::Error::other("unsupported"));
            }
            self.0.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_terminal_without_bracketed_paste_still_gets_the_alternate_screen() {
        let mut out = NoPaste::default();

        assert!(enter_screen(&mut out, true).unwrap());

        assert!(find(&out.0, b"\x1b[?1049h").is_some(), "{:?}", out.0);
        assert!(find(&out.0, b"\x1b[>1u").is_some(), "{:?}", out.0);
    }

    /// A terminal whose writes of the keyboard-enhancement push fail.
    #[derive(Default)]
    struct NoPush(Vec<u8>);

    impl Write for NoPush {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if find(buf, b">").is_some() {
                return Err(io::Error::other("unsupported"));
            }
            self.0.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_failed_keyboard_push_is_not_reported_as_pushed() {
        let mut out = NoPush::default();

        assert!(!enter_screen(&mut out, true).unwrap());

        assert!(find(&out.0, b"\x1b[?1049h").is_some(), "{:?}", out.0);
        assert!(find(&out.0, b"\x1b[>1u").is_none(), "{:?}", out.0);
    }

    /// A terminal whose alternate-screen write fails.
    #[derive(Default)]
    struct NoAlt(Vec<u8>);

    impl Write for NoAlt {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if find(buf, b"?1049h").is_some() {
                return Err(io::Error::other("unsupported"));
            }
            self.0.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_failed_alternate_screen_never_pushes_keyboard_flags() {
        let mut out = NoAlt::default();

        assert!(enter_screen(&mut out, true).is_err());

        assert!(find(&out.0, b"\x1b[>1u").is_none(), "{:?}", out.0);
    }

    #[test]
    fn leaving_the_screen_turns_bracketed_paste_off_before_the_alternate_screen() {
        let mut out = Vec::new();

        leave_screen(&mut out, false);

        let paste = find(&out, b"\x1b[?2004l").expect("bracketed paste off");
        let screen = find(&out, b"\x1b[?1049l").expect("alternate screen left");
        assert!(paste < screen, "{out:?}");
        assert!(find(&out, b"\x1b[<1u").is_none(), "{out:?}");
    }

    #[test]
    fn a_restore_with_no_push_does_not_pop_keyboard_flags() {
        let mut out = Vec::new();

        leave_screen(&mut out, false);

        assert!(find(&out, b"\x1b[<1u").is_none(), "{out:?}");
        assert!(find(&out, b"\x1b[?1049l").is_some(), "{out:?}");
    }

    #[test]
    fn leaving_the_screen_with_enhanced_keys_pops_before_paste_and_the_screen() {
        let mut out = Vec::new();

        leave_screen(&mut out, true);

        let pop = find(&out, b"\x1b[<1u").expect("enhanced keys popped");
        let paste = find(&out, b"\x1b[?2004l").expect("bracketed paste off");
        let screen = find(&out, b"\x1b[?1049l").expect("alternate screen left");
        assert!(pop < paste, "{out:?}");
        assert!(paste < screen, "{out:?}");
    }

    #[test]
    fn dropping_a_session_restores_exactly_once() {
        let restored = Cell::new(0);

        {
            let _session =
                TerminalSession::new(|| Ok(()), || restored.set(restored.get() + 1)).unwrap();
            assert_eq!(restored.get(), 0);
        }

        assert_eq!(restored.get(), 1);
    }

    #[test]
    fn an_early_return_still_restores() {
        let restored = Cell::new(0);
        let run = || -> io::Result<()> {
            let _session = TerminalSession::new(|| Ok(()), || restored.set(restored.get() + 1))?;
            Err(io::Error::other("draw failed"))
        };

        assert!(run().is_err());

        assert_eq!(restored.get(), 1);
    }

    #[test]
    fn a_failed_enter_restores_whatever_was_half_done() {
        let restored = Cell::new(0);

        let session = TerminalSession::new(
            || Err(io::Error::other("no alternate screen")),
            || restored.set(restored.get() + 1),
        );

        assert!(session.is_err());
        assert_eq!(restored.get(), 1);
    }

    #[test]
    fn a_failed_re_read_keeps_the_review_state_and_the_text_it_had() {
        let tmp = tempfile::tempdir().unwrap();
        let reviews = Reviews::new(crate::store::Store::new(tmp.path().join("data")));
        let current = ReviewStatus {
            state: crate::model::ReviewState::Turn(Side::Agent),
            latest: None,
        };
        let app = App::open(
            View {
                lines: vec!["one".into()],
                sha256: "shown".into(),
                ..View::default()
            },
            "scott",
            (40, 5),
        );

        let view = reread(&reviews, &tmp.path().join("gone.md"), &app, &current);

        assert!(view.threads.is_empty());
        assert_eq!(view.review, current);
        assert_eq!(
            (view.lines, view.sha256.as_str()),
            (vec!["one".to_string()], "shown")
        );
    }
}
