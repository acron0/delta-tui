//! A finder's line: a command and `| Δ <terms>`, its filter, edited as plain text. A line whose
//! command only reads runs again as it is edited (live); any other runs when enter is pressed,
//! and typing never makes a line live: only enter, or an app's own command, does.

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
    assert_eq!(state.line, "ls zz-one.txt zz-two.txt | Δ \"\"");
    assert!(state.live && state.runs_live, "{state:#?}");
    assert!(
        ctx.finder()
            .input
            .contains("ls zz-one.txt zz-two.txt | Δ \""),
        "{}",
        ctx.redact_buffer()
    );
}

/// The text cursor starts in the filter's quotes, so that typing filters.
#[test]
fn typing_at_first_filters() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = open(&mut ctx, "ls zz-one.txt zz-two.txt", None, 2);
    ctx.update(&mut app, keys("two"));
    let finder = ctx.wait_for_finder(&mut app, |finder| finder.matched() == 1);
    assert_eq!(finder.state().line, "ls zz-one.txt zz-two.txt | Δ \"two\"");
    assert_eq!(finder.items(), ["zz-two.txt"]);
}

/// `finder-exact` starts the filter with `--exact`.
#[test]
fn finder_exact_starts_the_filter_exact() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    ctx.config().general.finder_exact = true;
    let _app = open(&mut ctx, "ls zz-one.txt zz-two.txt", None, 2);
    assert_eq!(
        state(&ctx).line,
        "ls zz-one.txt zz-two.txt | Δ --exact \"\""
    );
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

/// An edit leaving a command that may do more than read does not run it: enter does, and the
/// line is no longer live.
#[test]
fn a_command_that_may_do_more_than_read_runs_only_on_enter() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = open(&mut ctx, "ls zz-one.txt zz-two.txt", None, 2);
    ctx.update(&mut app, keys("<ctrl+a><ctrl+k>printf 'x\\n'"));
    settle(&mut ctx, &mut app);
    let state = state(&ctx);
    assert_eq!(ctx.finder().items(), ["zz-one.txt", "zz-two.txt"]);
    assert!(state.live && !state.runs_live, "{state:#?}");

    ctx.update(&mut app, keys("<enter>"));
    let finder = wait_for_items(&mut ctx, &mut app, &["x"]);
    assert!(!finder.state().live, "{:#?}", finder.state());
}

/// Once a line is not live, typing runs nothing, even a command that only reads: enter runs it,
/// and makes the line live again.
#[test]
fn typing_never_makes_a_line_live_and_enter_does() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = open(&mut ctx, "ls zz-one.txt zz-two.txt", None, 2);
    ctx.update(&mut app, keys("<ctrl+a><ctrl+k>printf 'x\\n'<enter>"));
    wait_for_items(&mut ctx, &mut app, &["x"]);

    ctx.update(&mut app, keys("<ctrl+a><ctrl+k>ls zz-one.txt"));
    settle(&mut ctx, &mut app);
    assert_eq!(ctx.finder().items(), ["x"]);
    assert!(!state(&ctx).live);

    ctx.update(&mut app, keys("<enter>"));
    let finder = wait_for_items(&mut ctx, &mut app, &["zz-one.txt"]);
    assert!(finder.state().live && finder.state().runs_live);
}

/// enter opens the selected item when the list is the line's output, and only then.
#[test]
fn enter_opens_the_selected_item_once_the_list_is_the_lines_output() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = open(&mut ctx, "ls zz-one.txt zz-two.txt", None, 2);
    ctx.update(
        &mut app,
        keys("<ctrl+a><ctrl+k>printf 'zz-two.txt\\n'<enter>"),
    );
    wait_for_items(&mut ctx, &mut app, &["zz-two.txt"]);

    ctx.update(&mut app, keys("<enter>"));

    assert!(!ctx.shows_finder(), "{}", ctx.redact_buffer());
    assert!(
        ctx.redact_buffer().contains("two contents"),
        "{}",
        ctx.redact_buffer()
    );
}

/// An app's starting query is selected, between single quotes: what is typed first replaces it,
/// and a key that deletes deletes it.
#[test]
fn the_starting_query_is_selected_and_typing_replaces_it() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = open(&mut ctx, "ls {query}", Some("zz-one.txt"), 1);
    assert_eq!(state(&ctx).line, "ls 'zz-one.txt' | Δ \"\"");

    ctx.update(&mut app, keys("zz-two.txt"));
    let finder = wait_for_items(&mut ctx, &mut app, &["zz-two.txt"]);
    assert_eq!(finder.state().line, "ls 'zz-two.txt' | Δ \"\"");

    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = open(&mut ctx, "ls {query}", Some("zz-one.txt"), 1);
    ctx.update(&mut app, keys("<backspace>"));
    assert_eq!(state(&ctx).line, "ls '' | Δ \"\"");
}

/// An app's command runs again as one word in place of its `{query}` is edited, though delta
/// tui has no model of it: the app's user chose it. Any other edit leaves a command that runs
/// only on enter.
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
    let line = "grep -rn 'contents' zz-one.txt zz-two.txt | Δ \"\"";
    assert_eq!(state(&ctx).line, line);

    ctx.update(&mut app, keys("<tab>"));
    assert_eq!(state(&ctx).position, line.chars().count() - 1);
    ctx.update(&mut app, keys("<tab>"));
    assert_eq!(state(&ctx).position, "grep -rn 'contents".len());
    ctx.update(&mut app, keys("<shift+tab>"));
    assert_eq!(state(&ctx).position, line.chars().count() - 1);
}

/// Coming back to a finder runs a live line again, as what was done may have changed what it
/// lists; a line run by enter, which may do more than read, is not run again.
#[test]
fn coming_back_runs_only_a_live_line_again() {
    let mut ctx = setup_clone!();
    two_files(&ctx);
    let mut app = open(&mut ctx, "ls zz-one.txt zz-two.txt", None, 2);
    ctx.update(
        &mut app,
        keys("<ctrl+a><ctrl+k>echo zz-one.txt >> runs; cat runs<enter>"),
    );
    wait_for_items(&mut ctx, &mut app, &["zz-one.txt"]);

    ctx.update(&mut app, keys("<enter>"));
    assert!(!ctx.shows_finder(), "{}", ctx.redact_buffer());
    ctx.update(&mut app, keys("<left>"));
    settle(&mut ctx, &mut app);

    assert_eq!(
        fs::read_to_string(ctx.dir.join("runs")).unwrap(),
        "zz-one.txt\n"
    );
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
