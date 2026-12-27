//! `delta tui filter`, which `Δ` in a finder's command line stands for: it prints the lines of
//! its input that a finder over them lists for the same filter, in the same order.

use super::finder::{init_with_file_command, settle, type_and_wait};
use super::*;
use crate::cli::{Args, Commands};
use clap::Parser;
use std::path::Path;

/// What `delta tui filter <args>` prints given `input` in `dir`, and whether it kept a line.
fn filter(args: &[&str], input: &str, dir: &Path) -> (String, bool) {
    let parsed = Args::try_parse_from(["gitu", "filter"].iter().chain(args)).unwrap();
    let Some(Commands::Filter { exact, terms }) = parsed.command else {
        panic!("{parsed:?}");
    };
    let mut output = vec![];
    let kept =
        crate::finder::filter::run(exact, &terms, input.as_bytes(), &mut output, dir).unwrap();
    (String::from_utf8(output).unwrap(), kept)
}

/// For paths, search results and other text, fuzzy and exact, the command prints what the
/// finder lists, in its order.
#[test]
fn filter_prints_the_lines_a_finder_lists_for_the_same_filter() {
    let paths = "src/ab.rs\nsrc/a_b.rs\nxab\nb/a.rs\n";
    let matches = "src/ab.rs:1:fn ab\nb/a.rs:2:ab here\nsrc/a_b.rs:3:nothing\n";
    let text = "abc\na_b_c\nxabcx\ncab\n";
    for (n, (rows, typed, exact)) in [
        (paths, "ab", false),
        (paths, "ab", true),
        (paths, "rs !src", false),
        (matches, "ab", false),
        (matches, "here", false),
        (text, "abc", false),
        (text, "^ab", false),
        (text, "", false),
    ]
    .into_iter()
    .enumerate()
    {
        let mut ctx = TestContext::setup_clone(&format!("filter_prints_{n}"));
        for path in paths.lines() {
            let path = ctx.dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "1\n2\n3\n").unwrap();
        }
        ctx.config().general.finder_exact = exact;
        let mut app =
            init_with_file_command(&mut ctx, &format!("printf '{}'", rows.replace('\n', "\\n")));
        type_and_wait(&mut ctx, &mut app, ".", rows.lines().count());
        ctx.update(&mut app, keys(typed));
        settle(&mut ctx, &mut app);
        let listed = ctx.finder().items();

        let mut args = vec![];
        if exact {
            args.push("--exact");
        }
        args.push(typed);
        let (printed, kept) = filter(&args, rows, &ctx.dir);

        let printed: Vec<&str> = printed.lines().collect();
        assert_eq!(printed, listed, "{rows:?} {typed:?} exact {exact}");
        assert_eq!(kept, !listed.is_empty(), "{rows:?} {typed:?}");
    }
}

/// Terms given as separate words are one filter, as typed after `Δ` they are.
#[test]
fn filter_joins_its_words_into_one_filter() {
    let dir = Path::new(".");
    let rows = "ab\nba\nb\n";
    assert_eq!(filter(&["a", "b"], rows, dir), filter(&["a b"], rows, dir));
    assert_eq!(filter(&["a", "b"], rows, dir).0, "ab\nba\n");
}

/// A term may start with `!` or `^`, and a term starting with `-` follows `--`.
#[test]
fn filter_takes_terms_starting_with_punctuation() {
    let dir = Path::new(".");
    assert_eq!(filter(&["!a"], "ab\nb\n", dir).0, "b\n");
    assert_eq!(filter(&["--", "-b"], "a-b\nb\n", dir).0, "a-b\n");
}

/// Nothing kept is a failure, as it is for grep and `fzf --filter`.
#[test]
fn filter_reports_when_it_keeps_nothing() {
    assert_eq!(
        filter(&["zzz"], "a\n", Path::new(".")),
        (String::new(), false)
    );
}
