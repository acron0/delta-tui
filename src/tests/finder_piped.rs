//! Rows delta tui is given that lead to files, piped in or listed by a command given on the
//! command line: grep rows and lists of paths, in one finder whatever kind the rows are.

use super::*;

/// Files `zz-a.txt`, and `zz-b.txt` in `sub/`.
fn files(ctx: &TestContext) {
    fs::write(ctx.dir.join("zz-a.txt"), "a contents\n").unwrap();
    fs::create_dir_all(ctx.dir.join("sub")).unwrap();
    fs::write(ctx.dir.join("sub").join("zz-b.txt"), "b contents\n").unwrap();
}

/// A list of paths piped in, as fd or find prints one, opens files over them, which can be
/// shown as a tree and gone to.
#[test]
fn paths_piped_in_open_files_over_them() {
    let mut ctx = setup_clone!();
    files(&ctx);

    let mut app = ctx.init_app_with_patch("zz-a.txt\nsub/zz-b.txt\n".to_owned());

    let finder = ctx.wait_for_finder(&mut app, |finder| finder.matched() == 2);
    assert_eq!(finder.state().name, "files", "{finder:#?}");
    ctx.update(&mut app, keys("<ctrl+l>"));
    let finder = ctx.wait_for_finder(&mut app, |finder| finder.state().tree);
    assert_eq!(finder.items(), ["sub/", "zz-a.txt"], "{finder:#?}");
    ctx.update(&mut app, keys("<ctrl+l>b<enter>"));
    assert!(
        ctx.redact_buffer().contains("b contents"),
        "{}",
        ctx.redact_buffer()
    );
}

/// The input row, without its margin.
fn input_row(ctx: &TestContext) -> String {
    ctx.finder().input.trim().to_owned()
}

/// Rows piped in from a process delta tui did not find show `<unknown>` where the pipeline's
/// command goes, as there is no command to run again.
#[test]
fn rows_from_a_process_not_found_come_from_unknown() {
    let mut ctx = setup_clone!();
    files(&ctx);

    for rows in ["zz-a.txt\nsub/zz-b.txt\n", "zz-a.txt:1:a contents\n"] {
        let mut app = ctx.init_app_with_patch_written_by(rows.to_owned(), None);
        ctx.wait_for_finder(&mut app, |finder| finder.matched() > 0);
        assert_eq!(input_row(&ctx), "<unknown> | Δ █", "{rows}");
        ctx.update(&mut app, keys("zz"));
        assert_eq!(input_row(&ctx), "<unknown> | Δ zz█", "{rows}");
    }
}

/// Rows piped in from a process found that delta tui does not run again show its command in
/// angle brackets, as it is not run.
#[test]
fn rows_from_a_process_not_run_again_show_its_command_in_angle_brackets() {
    let mut ctx = setup_clone!();
    files(&ctx);

    let mut app =
        ctx.init_app_with_patch_written_by("zz-a.txt\n".to_owned(), Some(&["sort", "-u"]));

    ctx.wait_for_finder(&mut app, |finder| finder.matched() == 1);
    // Not to run it again.
    ctx.update(&mut app, keys("n"));
    assert_eq!(input_row(&ctx), "<sort -u> | Δ █");
}

/// A finder over rows piped in is a screen to use, not text paged: it is not taken for empty,
/// which would end delta tui at once, nor printed when it fits, as `--quit-if-one-screen` does
/// with text.
#[test]
fn a_finder_over_rows_piped_in_stays_open() {
    let mut ctx = setup_clone!();
    files(&ctx);
    let mut app = ctx.init_app_with_patch_written_by("zz-a.txt\n".to_owned(), None);
    ctx.wait_for_finder(&mut app, |finder| finder.matched() == 1);

    assert!(!app.is_empty().unwrap());
    assert!(!app.print_if_one_screen(&mut ctx.term).unwrap());
}

/// delta tui started over `command`, given on the command line after `--`.
fn given(ctx: &mut TestContext, command: &[&str]) -> crate::app::App {
    let args = crate::cli::try_parse_with(
        <crate::cli::Args as clap::CommandFactory>::command(),
        ["gitu", "--"].into_iter().chain(command.iter().copied()),
    )
    .unwrap();
    let dir = ctx.dir.clone();
    ctx.init_app_with_args(dir, args)
}

/// A row that is a path, as `rg -l` prints, opens its file at the top.
#[test]
fn a_row_that_is_a_path_opens_its_file() {
    let mut ctx = setup_clone!();
    files(&ctx);
    let mut app = given(&mut ctx, &["printf", "sub/zz-b.txt\\n"]);
    ctx.wait_for_finder(&mut app, |finder| finder.matched() == 1);

    ctx.update(&mut app, keys("<enter>"));

    assert!(
        ctx.redact_buffer().contains("b contents"),
        "{}",
        ctx.redact_buffer()
    );
}

/// A command given on the command line can be shown as a tree of the files its rows have,
/// whether its rows are paths or matches with lines; coming back from the tree, the cursor is
/// on the first row of the file the tree's cursor was on.
#[test]
fn a_command_given_can_be_shown_as_a_tree_of_its_rows_files() {
    let mut ctx = setup_clone!();
    files(&ctx);
    let mut app = given(
        &mut ctx,
        &[
            "printf",
            "zz-a.txt:1:a contents\\nsub/zz-b.txt:1:b contents\\n",
        ],
    );
    ctx.wait_for_finder(&mut app, |finder| finder.matched() == 2);

    ctx.update(&mut app, keys("<ctrl+l>"));
    let finder = ctx.wait_for_finder(&mut app, |finder| finder.state().tree);
    assert_eq!(finder.items(), ["sub/", "zz-a.txt"], "{finder:#?}");

    // From zz-a.txt, where the tree starts, to sub/zz-b.txt.
    ctx.update(&mut app, keys("<up><right><down>"));
    assert_eq!(ctx.finder().selected().unwrap(), "zz-b.txt");
    ctx.update(&mut app, keys("<ctrl+l>"));
    assert_eq!(
        ctx.finder().selected().unwrap(),
        "sub/zz-b.txt:1:b contents"
    );
}

/// Update until the finder's list has no run going.
fn wait_for_runs(ctx: &mut TestContext, app: &mut crate::app::App) {
    ctx.wait_for_state(app, |_, app| {
        app.state
            .screens
            .last()
            .and_then(|screen| screen.finder.as_ref())
            .is_some_and(|finder| !finder.list.is_busy())
    });
}

/// `zz-a.txt` and `sub/zz-b.txt` as find lists them.
const FOUND: &str = "./zz-a.txt\n./sub/zz-b.txt\n";

/// A command found writing the rows piped in, which delta tui knows only reads, is run again,
/// and once its rows are found to be those piped in, it is the finder's command: shown, edited
/// and run again as any finder's is.
#[test]
fn a_command_known_to_only_read_found_writing_the_rows_is_run_again() {
    let mut ctx = setup_clone!();
    files(&ctx);

    let mut app = ctx.init_app_with_patch_written_by(
        FOUND.to_owned(),
        Some(&["find", ".", "-name", "zz-*.txt"]),
    );

    let finder = ctx.wait_for_finder(&mut app, |finder| !finder.state().command.is_empty());
    assert_eq!(finder.state().command, "find . -name 'zz-*.txt'");
    assert_eq!(input_row(&ctx), "find . -name 'zz-*.txt' | Δ █");
    assert_eq!(ctx.finder().matched(), 2);
}

/// A command found whose rows are not those piped in, as when it read what was piped to it, is
/// not taken for their command.
#[test]
fn a_command_found_whose_rows_are_not_those_piped_in_is_not_their_command() {
    let mut ctx = setup_clone!();
    files(&ctx);

    let mut app = ctx.init_app_with_patch_written_by(
        FOUND.to_owned(),
        Some(&["find", ".", "-name", "zz-a.txt"]),
    );
    ctx.wait_for_finder(&mut app, |finder| finder.matched() == 2);
    wait_for_runs(&mut ctx, &mut app);

    assert_eq!(input_row(&ctx), "<find . -name zz-a.txt> | Δ █");
    assert_eq!(ctx.finder().matched(), 2);
}

/// A known program with an option that writes is not run again.
#[test]
fn a_command_found_with_an_option_that_writes_is_not_run_again() {
    let mut ctx = setup_clone!();
    files(&ctx);

    let mut app = ctx.init_app_with_patch_written_by(
        "./zz-a.txt\n".to_owned(),
        Some(&["find", ".", "-name", "zz-a.txt", "-delete"]),
    );
    ctx.wait_for_finder(&mut app, |finder| finder.matched() == 1);
    wait_for_runs(&mut ctx, &mut app);

    assert!(ctx.dir.join("zz-a.txt").exists());
    assert_eq!(input_row(&ctx), "<find . -name zz-a.txt -delete> | Δ █");
}

/// `list.txt`, listing the files, for a command delta tui does not know to cat.
fn listed(ctx: &TestContext) {
    fs::write(ctx.dir.join("list.txt"), "zz-a.txt\nsub/zz-b.txt\n").unwrap();
}

/// delta tui asks before running again a command it does not know only reads; y runs it.
#[test]
fn a_command_not_known_to_only_read_is_run_again_if_the_user_says_so() {
    let mut ctx = setup_clone!();
    files(&ctx);
    listed(&ctx);
    let mut app = ctx.init_app_with_patch_written_by(
        "zz-a.txt\nsub/zz-b.txt\n".to_owned(),
        Some(&["cat", "list.txt"]),
    );
    ctx.wait_for_finder(&mut app, |finder| finder.matched() == 2);
    assert_eq!(
        input_row(&ctx),
        "OK to rerun command on change? `cat list.txt` [y/n/a: always run cat]"
    );

    ctx.update(&mut app, keys("y"));

    let finder = ctx.wait_for_finder(&mut app, |finder| !finder.state().command.is_empty());
    assert_eq!(finder.state().command, "cat list.txt");
}

/// n, or any other key, leaves the rows as they were piped in; any other key also does what it
/// does.
#[test]
fn a_command_not_known_to_only_read_is_not_run_again_unless_the_user_says_so() {
    let mut ctx = setup_clone!();
    files(&ctx);
    listed(&ctx);
    for (answer, typed) in [("n", ""), ("b", "b")] {
        let mut app = ctx.init_app_with_patch_written_by(
            "zz-a.txt\nsub/zz-b.txt\n".to_owned(),
            Some(&["cat", "list.txt"]),
        );
        ctx.wait_for_finder(&mut app, |finder| finder.matched() == 2);

        ctx.update(&mut app, keys(answer));
        wait_for_runs(&mut ctx, &mut app);

        assert_eq!(ctx.finder().state().command, "", "{answer}");
        assert_eq!(
            input_row(&ctx),
            format!("<cat list.txt> | Δ {typed}█"),
            "{answer}"
        );
    }
}

/// a runs the command again, and adds its program to `rerun-programs` in git config, so that
/// delta tui does not ask again.
#[test]
fn always_adds_the_program_to_those_run_again_without_asking() {
    let mut ctx = setup_clone!();
    files(&ctx);
    listed(&ctx);
    // A [delta] section in the repository's config, where the setting is added.
    run(
        &ctx.dir,
        &["git", "config", "delta.finder-pipeline", "true"],
    );
    let mut app = ctx.init_app_with_patch_written_by(
        "zz-a.txt\nsub/zz-b.txt\n".to_owned(),
        Some(&["cat", "list.txt"]),
    );
    ctx.wait_for_finder(&mut app, |finder| finder.matched() == 2);

    ctx.update(&mut app, keys("a"));

    ctx.wait_for_finder(&mut app, |finder| finder.state().command == "cat list.txt");
    let set = std::process::Command::new("git")
        .args(["config", "--get-all", "delta.rerun-programs"])
        .current_dir(&ctx.dir)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&set.stdout), "cat\n");
}

/// A program in `rerun-programs` is run again without asking.
#[test]
fn a_program_in_rerun_programs_is_run_again_without_asking() {
    let mut ctx = setup_clone!();
    files(&ctx);
    listed(&ctx);
    ctx.config().general.rerun_programs = vec!["cat".to_owned()];

    let mut app = ctx.init_app_with_patch_written_by(
        "zz-a.txt\nsub/zz-b.txt\n".to_owned(),
        Some(&["cat", "list.txt"]),
    );

    let finder = ctx.wait_for_finder(&mut app, |finder| !finder.state().command.is_empty());
    assert_eq!(finder.state().command, "cat list.txt");
}

/// Paths piped in from a directory are paths from that directory.
#[test]
fn paths_piped_in_in_a_directory_go_to_files_there() {
    let mut ctx = setup_clone!();
    files(&ctx);
    let args = crate::cli::Args {
        dir: Some(ctx.dir.join("sub")),
        ..crate::cli::Args::default()
    };
    let mut app = ctx.init_app_with_patch_and_args(args, "zz-b.txt\n".to_owned());
    ctx.wait_for_finder(&mut app, |finder| finder.matched() == 1);

    ctx.update(&mut app, keys("<enter>"));

    assert!(
        ctx.redact_buffer().contains("b contents"),
        "{}",
        ctx.redact_buffer()
    );
}

/// Whether the finder's selected row was drawn by the renderer: the stand-in for delta draws a
/// path in magenta, color 5.
fn drawn(app: &crate::app::App) -> bool {
    let finder = app.state.screens.last().unwrap().finder.as_ref().unwrap();
    finder
        .list
        .selected_item()
        .and_then(|item| item.rendered.as_ref())
        .is_some_and(|row| {
            row.spans
                .iter()
                .any(|(_, style)| style.fg == Some(crate::style::Color::Indexed(5)))
        })
}

/// Grep rows piped in are drawn by delta, as rows of a command delta tui runs are, whatever
/// wrote them.
#[test]
fn grep_rows_piped_in_are_drawn_by_delta() {
    let mut ctx = setup_clone!();
    files(&ctx);

    let mut app = ctx.init_app_with_patch("zz-a.txt:1:a contents\n".to_owned());

    ctx.wait_for_state(&mut app, |_, app| drawn(app));
}

/// Rows of a grep command delta tui runs that delta does not run itself are drawn by delta too.
#[test]
fn grep_rows_of_any_command_are_drawn_by_delta() {
    let mut ctx = setup_clone!();
    files(&ctx);

    let mut app = given(&mut ctx, &["grep", "-rn", "a contents", "."]);

    ctx.wait_for_state(&mut app, |_, app| drawn(app));
}
