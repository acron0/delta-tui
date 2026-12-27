//! What a finder's command prints decides how its rows are read, whichever app it is in: paths
//! are shown and opened as paths, with the tree; search results are rendered by delta and open
//! at their line. Commands delta tui knows (`crate::commands`) are read as their options say;
//! any other command by its first rows.

use super::*;
use crate::app::App;

/// `zz-a.txt` and `zz-b.txt` with lines matching `zzneedle`, and `zz-dir/bench-history`, a path
/// with a hyphen in its name.
fn files(ctx: &TestContext) {
    fs::write(
        ctx.dir.join("zz-a.txt"),
        "first line\nthe zzneedle line\nlast line\n",
    )
    .unwrap();
    fs::write(ctx.dir.join("zz-b.txt"), "zzneedle again\n").unwrap();
    fs::create_dir_all(ctx.dir.join("zz-dir")).unwrap();
    fs::write(ctx.dir.join("zz-dir/bench-history"), "history contents\n").unwrap();
}

/// delta tui started over `command`, as `delta tui -- <command>`.
fn given(ctx: &mut TestContext, command: &[&str]) -> App {
    let args = crate::cli::try_parse_with(
        <crate::cli::Args as clap::CommandFactory>::command(),
        ["gitu", "--"].into_iter().chain(command.iter().copied()),
    )
    .unwrap();
    let dir = ctx.dir.clone();
    ctx.init_app_with_args(dir, args)
}

/// A path is shown as it is and opens its file, a hyphen in its name included: it is not read
/// as a grep row `path-text`.
#[test]
fn a_path_with_a_hyphen_is_shown_and_opened_as_it_is() {
    let mut ctx = setup_clone!();
    files(&ctx);
    let mut app = given(&mut ctx, &["find", "zz-dir", "-type", "f"]);

    let finder = ctx.wait_for_finder(&mut app, |finder| finder.matched() == 1);
    assert_eq!(finder.items(), ["zz-dir/bench-history"]);

    ctx.update(&mut app, keys("<enter>"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("history contents"), "{screen}");
}

/// files' command edited to a search lists its matches, each opening at its line.
#[test]
fn files_command_edited_to_a_search_lists_matches_that_open_at_their_line() {
    let mut ctx = setup_clone!();
    files(&ctx);
    let mut app = ctx.init_app();
    ctx.update(
        &mut app,
        keys(".<shift+tab><ctrl+u>git grep -n --untracked the.zzneedle"),
    );

    let finder = ctx.wait_for_finder(&mut app, |finder| finder.matched() == 1);
    assert!(
        finder.items()[0].contains("the zzneedle line"),
        "{finder:#?}"
    );

    ctx.update(&mut app, keys("<enter>"));
    let screen = ctx.redact_buffer();
    let cursor = screen
        .lines()
        .find(|row| row.starts_with('▌'))
        .unwrap_or_default();
    assert!(cursor.contains("the zzneedle line"), "{screen}");
}

/// search's command edited to list the files that match offers the tree, as files does.
#[test]
fn search_listing_paths_offers_the_tree() {
    let mut ctx = setup_clone!();
    files(&ctx);
    ctx.config().general.apps.get_mut("search").unwrap().insert(
        "source".to_owned(),
        "git grep -l --untracked -e {query}".to_owned(),
    );
    let mut app = ctx.init_app();
    ctx.update(&mut app, keys(",zzneedle"));
    ctx.wait_for_finder(&mut app, |finder| finder.matched() == 2);

    ctx.update(&mut app, keys("<ctrl+l>"));

    assert!(ctx.finder().state().tree, "{}", ctx.redact_buffer());
}

/// A search given on the command line has its pattern as its query: the command keeps a slot
/// for it, and the minimal row edits it.
#[test]
fn a_search_given_on_the_command_line_has_its_pattern_as_its_query() {
    let mut ctx = setup_clone!();
    files(&ctx);
    let mut app = given(&mut ctx, &["git", "grep", "-n", "--untracked", "zzneedle"]);
    ctx.wait_for_finder(&mut app, |finder| finder.matched() == 2);

    let state = ctx.finder().state().clone();
    assert_eq!(
        (state.command.as_str(), state.query.as_str()),
        ("git grep -n --untracked {query}", "zzneedle")
    );

    // The minimal row, from the filter.
    ctx.update(&mut app, keys("<tab>"));
    assert_eq!(ctx.finder().state().mode, "minimal");
    ctx.update(
        &mut app,
        keys("<backspace><backspace><backspace><backspace><backspace><backspace>"),
    );
    let state = ctx.finder().state().clone();
    assert_eq!(state.query, "zz");
}

/// A command that changes files or runs other commands is not run, as a finder runs its command
/// again on every edit.
#[test]
fn a_command_that_changes_files_is_not_run() {
    let mut ctx = setup_clone!();
    files(&ctx);
    let mut app = given(&mut ctx, &["find", "zz-dir", "-type", "f", "-delete"]);

    ctx.wait_for_finder(&mut app, |finder| {
        finder.list.iter().any(|row| row.contains("changes files"))
    });
    assert!(ctx.dir.join("zz-dir/bench-history").exists());
}

/// A command whose output is not one path or match per row, such as counts, is not listed: the
/// list says so.
#[test]
fn a_command_that_prints_no_rows_is_not_listed() {
    let mut ctx = setup_clone!();
    files(&ctx);
    let mut app = given(&mut ctx, &["git", "grep", "-c", "--untracked", "zzneedle"]);

    ctx.wait_for_finder(&mut app, |finder| {
        finder
            .list
            .iter()
            .any(|row| row.contains("doesn't print one path or match per line"))
    });
}

/// The rows of a command delta tui has no model of are read by what they are: paths as paths,
/// grep rows as matches opening at their line, anything else as text.
#[test]
fn an_unknown_commands_rows_are_read_by_what_they_are() {
    let mut ctx = setup_clone!();
    files(&ctx);

    let mut app = given(
        &mut ctx,
        &["sh", "-c", "printf '%s\\n' zz-dir/bench-history"],
    );
    let finder = ctx.wait_for_finder(&mut app, |finder| finder.matched() == 1);
    assert_eq!(finder.items(), ["zz-dir/bench-history"]);
    ctx.update(&mut app, keys("<ctrl+l>"));
    assert!(ctx.finder().state().tree, "{}", ctx.redact_buffer());

    let mut app = given(
        &mut ctx,
        &["sh", "-c", "git grep -n --untracked the.zzneedle"],
    );
    ctx.wait_for_finder(&mut app, |finder| finder.matched() == 1);
    ctx.update(&mut app, keys("<enter>"));
    let screen = ctx.redact_buffer();
    let cursor = screen
        .lines()
        .find(|row| row.starts_with('▌'))
        .unwrap_or_default();
    assert!(cursor.contains("the zzneedle line"), "{screen}");

    let mut app = given(&mut ctx, &["sh", "-c", "printf '%s\\n' hello there"]);
    let finder = ctx.wait_for_finder(&mut app, |finder| finder.matched() == 2);
    assert_eq!(finder.items(), ["hello", "there"]);
}
