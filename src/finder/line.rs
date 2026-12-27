//! A finder's command line, as the shell would read it: a command, then `| Δ <terms>`, the
//! filter, which is `delta tui filter <terms>`.

use std::ops::Range;

/// What the line shows in place of a command for rows piped to delta tui.
pub(crate) const STDIN: &str = "<stdin>";

/// A word of a command line, as the shell reads it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Word {
    /// The word with its quotes and escapes taken away: the argument a program is given.
    pub(crate) value: String,
    /// The chars of the line it is.
    pub(crate) span: Range<usize>,
    /// Where typing at the end of its text goes: before its closing quote, if it ends with one.
    pub(crate) text_end: usize,
    /// Whether the shell would make it something else: a `$` before a name, `{` or `(`, a
    /// backtick, or outside quotes a glob or a leading `~`.
    pub(crate) expands: bool,
}

/// A part of a command line.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Token {
    Word(Word),
    /// `|`, at these chars.
    Pipe(Range<usize>),
    /// Any other of the shell's operators, such as `;`, `&&`, `>` or `(`, at these chars.
    Operator(Range<usize>),
}

/// The parts of `line`, or what is wrong with it.
pub(crate) fn lex(_line: &str) -> Result<Vec<Token>, String> {
    todo!()
}

/// What a line runs, and how it filters what is listed.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Parsed {
    /// What comes before the filter, trimmed: empty if nothing does.
    pub(crate) command: String,
    /// The command's words, if it is only words that the shell gives as they are: a program and
    /// its arguments, run without a shell.
    pub(crate) words: Option<Vec<Word>>,
    /// The filter, if the line ends with one.
    pub(crate) filter: Option<Filter>,
}

/// The filter that ends a line: `Δ [--exact] <terms>`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Filter {
    /// The terms, joined by spaces.
    pub(crate) terms: String,
    pub(crate) exact: bool,
    /// Where typing adds to the terms: the end of the last term's text, or the end of the line.
    pub(crate) stop: usize,
}

/// What `line` runs and filters with, or what is wrong with it.
pub(crate) fn parse(_line: &str) -> Result<Parsed, String> {
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        lex(line)
            .unwrap()
            .into_iter()
            .map(|token| match token {
                Token::Word(word) => word.value,
                Token::Pipe(_) => "|".to_owned(),
                Token::Operator(span) => line.chars().skip(span.start).take(span.len()).collect(),
            })
            .collect()
    }

    fn word(line: &str, n: usize) -> Word {
        match lex(line).unwrap().swap_remove(n) {
            Token::Word(word) => word,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_line_is_read_as_the_shell_reads_words_and_operators() {
        assert_eq!(
            words("rg -e 'a b' \"c d\" e\\ f"),
            ["rg", "-e", "a b", "c d", "e f"]
        );
        assert_eq!(words("rg 'a|b' | wc"), ["rg", "a|b", "|", "wc"]);
        assert_eq!(words("a||b"), ["a", "||", "b"]);
        assert_eq!(words("make 2>&1; ls"), ["make", "2", ">&", "1", ";", "ls"]);
        assert_eq!(words("a && b > c"), ["a", "&&", "b", ">", "c"]);
        assert_eq!(words("echo 'it''s'"), ["echo", "its"]);
        assert_eq!(words(""), Vec::<String>::new());
    }

    #[test]
    fn a_substitution_is_part_of_its_word_whatever_is_in_it() {
        assert_eq!(
            words("echo $(ls | wc -l) x"),
            ["echo", "$(ls | wc -l)", "x"]
        );
        assert_eq!(words("echo `ls | wc` x"), ["echo", "`ls | wc`", "x"]);
        assert_eq!(
            words("echo $(echo $(a) ')') x"),
            ["echo", "$(echo $(a) ')')", "x"]
        );
        assert!(word("echo $(ls)", 1).expands);
    }

    #[test]
    fn a_word_expands_if_the_shell_would_change_it() {
        for line in [
            "$HOME", "${x}", "$1", "a*", "?", "[ab]", "~/x", "{a,b}", "\"$x\"", "`x`",
        ] {
            assert!(word(line, 0).expands, "{line}");
        }
        for line in ["'$HOME'", "'a*'", "foo$", "a~", "\\*", "'{a,b}'", "^ab"] {
            assert!(!word(line, 0).expands, "{line}");
        }
    }

    #[test]
    fn a_word_says_where_it_is_and_where_its_text_ends() {
        let quoted = word("rg -e 'foo'", 2);
        assert_eq!((quoted.span, quoted.text_end), (6..11, 10));
        let plain = word("rg foo", 1);
        assert_eq!((plain.span, plain.text_end), (3..6, 6));
        let empty = word("Δ ''", 1);
        assert_eq!((empty.value.as_str(), empty.text_end), ("", 3));
    }

    #[test]
    fn a_quote_that_is_not_closed_is_an_error() {
        assert!(lex("rg 'foo").is_err());
        assert!(lex("rg \"foo").is_err());
        assert!(lex("echo $(ls").is_err());
    }

    #[test]
    fn a_line_is_a_command_and_the_filter_that_ends_it() {
        let parsed = parse("rg -e foo | Δ 'ab'").unwrap();
        assert_eq!(parsed.command, "rg -e foo");
        let values: Vec<&str> = parsed
            .words
            .as_ref()
            .unwrap()
            .iter()
            .map(|w| w.value.as_str())
            .collect();
        assert_eq!(values, ["rg", "-e", "foo"]);
        assert_eq!(
            parsed.filter,
            Some(Filter {
                terms: "ab".to_owned(),
                exact: false,
                stop: 17
            })
        );
    }

    #[test]
    fn the_filter_is_delta_tui_filter_by_any_of_its_names() {
        for line in [
            "fd | Δ --exact a b",
            "fd | ∆ --exact 'a b'",
            "fd | delta tui filter --exact a 'b'",
        ] {
            let filter = parse(line).unwrap().filter.unwrap();
            assert_eq!(
                (filter.terms.as_str(), filter.exact),
                ("a b", true),
                "{line}"
            );
        }
        let filter = parse("fd | Δ").unwrap().filter.unwrap();
        assert_eq!((filter.terms.as_str(), filter.stop), ("", 6));
        assert_eq!(parse("fd | Δ -- -x").unwrap().filter.unwrap().terms, "-x");
    }

    #[test]
    fn a_line_without_a_filter_is_all_command() {
        let parsed = parse("ls -l").unwrap();
        assert_eq!((parsed.command.as_str(), parsed.filter), ("ls -l", None));
        assert_eq!(parse("Δ ab").unwrap().command, "");
        assert_eq!(parse("").unwrap().command, "");
    }

    #[test]
    fn a_command_using_the_shells_syntax_has_no_words_to_run_without_a_shell() {
        for line in [
            "find . | head | Δ x",
            "cargo test 2>&1 | Δ x",
            "ls $HOME | Δ x",
            "ls *.rs | Δ x",
            "<stdin> | Δ x",
        ] {
            assert_eq!(parse(line).unwrap().words, None, "{line}");
        }
        assert_eq!(
            parse("find . | head | Δ x").unwrap().command,
            "find . | head"
        );
        assert_eq!(parse("<stdin> | Δ x").unwrap().command, STDIN);
    }

    #[test]
    fn delta_filters_only_as_the_last_command_and_with_terms_as_written() {
        assert!(parse("Δ x | rg foo").is_err());
        assert!(parse("rg foo | Δ x | head").is_err());
        assert!(parse("rg foo | Δ $x").is_err());
        assert!(parse("rg foo | Δ x > out").is_err());
    }
}
