//! A finder's line: a command and `| Δ <terms>`, its filter, edited as plain text. A line whose
//! command is the app's own, or one delta tui has checked only reads, runs again as it is edited
//! (live); any other command never runs. Typing never makes a line live: only enter, or an app's
//! own command, does.

use super::finder::{init_with_fake_cat, init_with_file_command, settle, two_files};
use super::helpers::finder::{FinderFrame, FinderState};
use super::*;
use crate::app::App;

fn state(ctx: &TestContext) -> FinderState {
    ctx.finder().state().clone()
}

/// Open files over `source`, its starting query `query` if given, and wait for `matched` items.
fn open(ctx: &mut TestContext, source: &str, query: Option<&str>, matched: usize) -> App {
    if let Some(query) = query {
        ctx.config()
            .general
            .apps
            .get_mut("files")
            .unwrap()
            .insert("query".to_owned(), query.to_owned());
    }
    let mut app = init_with_file_command(ctx, source);
    ctx.update(&mut app, keys("."));
    ctx.wait_for_finder(&mut app, |finder| finder.matched() == matched);
    app
}

fn wait_for_items(ctx: &mut TestContext, app: &mut App, items: &[&str]) -> FinderFrame {
    ctx.wait_for_finder(app, |finder| finder.items() == items)
}

/// An app's line is its command and an empty filter, live from the start, as the app's own
/// command is one its user chose; the screen shows it.
#[test]
fn an_apps_line_is_its_command_and_the_filter_and_is_live() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let _app = open(&mut ctx, "ls zz-one.txt zz-two.txt", None, 2);
    let state = state(&ctx);
    assert_eq!(state.line, "ls zz-one.txt zz-two.txt | Δ ");
    assert!(state.live && state.runs_live, "{state:#?}");
    assert!(
        ctx.finder()
            .input
            .contains("ls zz-one.txt zz-two.txt | Δ █"),
        "{}",
        ctx.redact_buffer()
    );
}

/// A line that runs nothing, such as an empty one, is boxed as one that won't run: nothing runs
/// as it is edited until it has a command.
#[test]
fn an_empty_line_is_boxed_as_one_that_wont_run() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = open(&mut ctx, "ls zz-one.txt zz-two.txt", None, 2);

    ctx.update(&mut app, keys("<ctrl+a><ctrl+k>"));
    settle(&mut ctx, &mut app);

    let state = state(&ctx);
    assert!(state.live && !state.runs_live, "{state:#?}");
    let screen = ctx.redact_buffer();
    assert!(screen.contains('╭') && !screen.contains('┏'), "{screen}");
}

/// A line that runs as it is edited is boxed in heavy lines, and one that won't run in light ones,
/// so that the two differ whatever the colours.
#[test]
fn a_line_that_runs_live_is_boxed_in_heavy_lines_and_one_that_wont_in_light_ones() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = open(&mut ctx, "ls zz-one.txt zz-two.txt", None, 2);
    let screen = ctx.redact_buffer();
    assert!(
        screen.contains('┏') && screen.contains("┃ ls zz-one.txt") && screen.contains('┗'),
        "{screen}"
    );
    assert!(!screen.contains('╭'), "{screen}");

    ctx.update(&mut app, keys("<ctrl+a><ctrl+k>touch zz-made"));
    settle(&mut ctx, &mut app);
    let screen = ctx.redact_buffer();
    assert!(
        screen.contains('╭') && screen.contains("│ touch zz-made") && screen.contains('╰'),
        "{screen}"
    );
    assert!(!screen.contains('┏'), "{screen}");
}

/// The text cursor starts in the filter's quotes, so that typing filters.
#[test]
fn typing_at_first_filters() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = open(&mut ctx, "ls zz-one.txt zz-two.txt", None, 2);
    ctx.update(&mut app, keys("two"));
    let finder = ctx.wait_for_finder(&mut app, |finder| finder.matched() == 1);
    assert_eq!(finder.state().line, "ls zz-one.txt zz-two.txt | Δ two");
    assert_eq!(finder.items(), ["zz-two.txt"]);
}

/// `finder-exact` starts the filter with `--exact`.
#[test]
fn finder_exact_starts_the_filter_exact() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    ctx.config().general.finder_exact = true;
    let _app = open(&mut ctx, "ls zz-one.txt zz-two.txt", None, 2);
    assert_eq!(state(&ctx).line, "ls zz-one.txt zz-two.txt | Δ --exact ");
}

/// The line is plain text: any of it can be edited, with readline's keys, and an edit leaving a
/// command that only reads runs it, without enter.
#[test]
fn an_edit_leaving_a_command_that_only_reads_runs_it_without_enter() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = open(&mut ctx, "ls zz-one.txt zz-two.txt", None, 2);
    ctx.update(&mut app, keys("<ctrl+a><ctrl+k>ls zz-one.txt"));
    let finder = wait_for_items(&mut ctx, &mut app, &["zz-one.txt"]);
    assert_eq!(finder.state().line, "ls zz-one.txt");
    assert!(finder.state().runs_live);
}

/// A command that may do more than read never runs: not as it is typed, the box dimming, and not
/// on enter, which says why, the list staying as it was.
#[test]
fn a_command_that_may_do_more_than_read_never_runs() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = open(&mut ctx, "ls zz-one.txt zz-two.txt", None, 2);
    ctx.update(&mut app, keys("<ctrl+a><ctrl+k>touch zz-made"));
    settle(&mut ctx, &mut app);
    let state = state(&ctx);
    assert!(state.live && !state.runs_live, "{state:#?}");

    ctx.update(&mut app, keys("<enter>"));
    settle(&mut ctx, &mut app);

    assert!(!ctx.dir.join("zz-made").exists());
    assert_eq!(ctx.finder().items(), ["zz-one.txt", "zz-two.txt"]);
    let screen = ctx.redact_buffer();
    assert!(
        screen.contains("Won't run touch zz-made: delta tui doesn't know what touch does"),
        "{screen}"
    );
}

/// A program given as a path in the repository is not the program its file name is like, nor
/// one of that name on `PATH`: it never runs.
#[cfg(unix)]
#[test]
fn a_script_named_like_a_command_that_only_reads_never_runs() {
    use std::os::unix::fs::PermissionsExt;
    let mut ctx = setup_clone!();
    two_files(&ctx);
    for name in ["ls.sh", "ls", "rg"] {
        let script = ctx.dir.join(name);
        fs::write(&script, "#!/bin/sh\ntouch zz-made\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut app = open(&mut ctx, "ls zz-one.txt zz-two.txt", None, 2);
    for line in ["./ls.sh", "./ls zz-one.txt", "./rg one"] {
        ctx.update(&mut app, keys(&format!("<ctrl+a><ctrl+k>{line}")));
        settle(&mut ctx, &mut app);
        let state = state(&ctx);
        assert!(!state.runs_live, "{line}: {state:#?}");
        ctx.update(&mut app, keys("<enter>"));
        settle(&mut ctx, &mut app);
        assert!(!ctx.dir.join("zz-made").exists(), "{line}");
    }
}

/// Rows piped in are not a command's: the line is not live, and typing runs nothing, even a
/// command that only reads. enter runs it, and makes the line live.
#[test]
fn typing_never_makes_a_line_live_and_enter_does() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = ctx.init_app_with_patch("zz-one.txt\nzz-two.txt\n".to_owned());
    ctx.wait_for_finder(&mut app, |finder| finder.matched() == 2);
    assert!(!state(&ctx).live);

    ctx.update(&mut app, keys("<ctrl+a><ctrl+k>ls zz-one.txt"));
    settle(&mut ctx, &mut app);
    assert_eq!(ctx.finder().items(), ["zz-one.txt", "zz-two.txt"]);
    assert!(!state(&ctx).live);

    ctx.update(&mut app, keys("<enter>"));
    let finder = wait_for_items(&mut ctx, &mut app, &["zz-one.txt"]);
    assert!(finder.state().live && finder.state().runs_live);
}

/// enter opens the selected item when the list is the line's output, and otherwise runs the
/// line.
#[test]
fn enter_opens_the_selected_item_once_the_list_is_the_lines_output() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = ctx.init_app_with_patch("zz-one.txt\nzz-two.txt\n".to_owned());
    ctx.wait_for_finder(&mut app, |finder| finder.matched() == 2);
    ctx.update(&mut app, keys("<ctrl+a><ctrl+k>ls zz-two.txt<enter>"));
    wait_for_items(&mut ctx, &mut app, &["zz-two.txt"]);

    ctx.update(&mut app, keys("<enter>"));

    assert!(!ctx.shows_finder(), "{}", ctx.redact_buffer());
    assert!(
        ctx.redact_buffer().contains("two contents"),
        "{}",
        ctx.redact_buffer()
    );
}

/// An app's starting query is selected, as the shell reads it, with no quotes: what is typed
/// first replaces it, and a key that deletes deletes it.
#[test]
fn the_starting_query_is_selected_and_typing_replaces_it() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = open(&mut ctx, "ls {query}", Some("zz-one.txt"), 1);
    assert_eq!(state(&ctx).line, "ls zz-one.txt | Δ ");

    ctx.update(&mut app, keys("zz-two.txt"));
    let finder = wait_for_items(&mut ctx, &mut app, &["zz-two.txt"]);
    assert_eq!(finder.state().line, "ls zz-two.txt | Δ ");

    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = open(&mut ctx, "ls {query}", Some("zz-one.txt"), 1);
    ctx.update(&mut app, keys("<backspace>"));
    assert_eq!(state(&ctx).line, "ls  | Δ ");
}

/// A starting query the shell would read otherwise is in single quotes, which are selected with
/// it, so that what is typed first replaces the word as it is written.
#[test]
fn a_starting_query_is_quoted_only_if_the_shell_needs_it() {
    let mut ctx = setup_clone!();
    fs::write(ctx.dir.join("zz one.txt"), "one\n").unwrap();
    two_files(&ctx);
    let mut app = open(&mut ctx, "ls {query}", Some("zz one.txt"), 1);
    assert_eq!(state(&ctx).line, "ls 'zz one.txt' | Δ ");
    assert_eq!(state(&ctx).position, "ls 'zz one.txt".len());

    ctx.update(&mut app, keys("zz-two.txt"));
    let finder = wait_for_items(&mut ctx, &mut app, &["zz-two.txt"]);
    assert_eq!(finder.state().line, "ls zz-two.txt | Δ ");
}

/// A line starts with the filter's terms empty and nothing after `Δ` but a space, the text
/// cursor after it, where terms are typed, and tab's stop there.
#[test]
fn the_filter_starts_with_no_terms_and_the_cursor_where_they_are_typed() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = open(&mut ctx, "ls {query} zz-two.txt", Some("zz-one.txt"), 2);
    let line = "ls zz-one.txt zz-two.txt | Δ ";
    assert_eq!(state(&ctx).line, line);

    ctx.update(&mut app, keys("<tab>"));
    assert_eq!(state(&ctx).position, line.chars().count());
    ctx.update(&mut app, keys("two"));
    let finder = wait_for_items(&mut ctx, &mut app, &["zz-two.txt"]);
    assert_eq!(finder.state().line, "ls zz-one.txt zz-two.txt | Δ two");
}

/// An app's command runs again as one word in place of its `{query}` is edited, though delta
/// tui has no model of it: the app's user chose it. Any other edit leaves a command that never
/// runs.
#[test]
fn an_apps_command_runs_live_with_one_word_in_place_of_its_query() {
    let mut ctx = setup_clone!();
    let mut app = open(&mut ctx, "printf '%s\\n' {query}", Some("a"), 1);
    ctx.update(&mut app, keys("b"));
    let finder = wait_for_items(&mut ctx, &mut app, &["b"]);
    assert!(finder.state().runs_live);

    ctx.update(&mut app, keys("<ctrl+a>x"));
    settle(&mut ctx, &mut app);
    assert_eq!(ctx.finder().items(), ["b"]);
    assert!(!state(&ctx).runs_live);
}

/// In a live line, tab moves the text cursor to the next place a search is changed, the
/// pattern, then the filter's terms; shift+tab back.
#[test]
fn tab_moves_between_the_pattern_and_the_filter_in_a_live_line() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = open(
        &mut ctx,
        "grep -rn {query} zz-one.txt zz-two.txt",
        Some("contents"),
        2,
    );
    let line = "grep -rn contents zz-one.txt zz-two.txt | Δ ";
    assert_eq!(state(&ctx).line, line);

    ctx.update(&mut app, keys("<tab>"));
    assert_eq!(state(&ctx).position, line.chars().count());
    ctx.update(&mut app, keys("<tab>"));
    assert_eq!(state(&ctx).position, "grep -rn contents".len());
    ctx.update(&mut app, keys("<shift+tab>"));
    assert_eq!(state(&ctx).position, line.chars().count());
}

/// What is wrong with a line is said on enter.
#[test]
fn enter_on_a_line_that_is_wrong_says_what_is_wrong() {
    let mut ctx = setup_clone!();
    let mut app = init_with_fake_cat(&mut ctx);
    ctx.update(&mut app, keys(".<ctrl+a><ctrl+k>Δ x | ls<enter>"));
    assert!(
        ctx.redact_buffer()
            .contains("it can only be the last command in the line"),
        "{}",
        ctx.redact_buffer()
    );
}
