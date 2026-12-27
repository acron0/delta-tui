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

/// The shell's operators, longest first.
const OPERATORS: [&str; 19] = [
    "||", "|&", "&&", ";;", ">>", ">&", ">|", "<<", "<&", "<>", "&>", "|", "&", ";", "<", ">", "(",
    ")", "\n",
];

const UNCLOSED: &str = "The line has a quote that isn't closed: close it";

/// The parts of `line`, or what is wrong with it: a quote or substitution not closed. A `#`
/// starting a word starts a comment, which is taken as an operator to the end of the line.
pub(crate) fn lex(line: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = line.chars().collect();
    let mut tokens = vec![];
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == ' ' || chars[i] == '\t' {
            i += 1;
        } else if let Some(len) = operator_at(&chars[i..]) {
            let span = i..i + len;
            tokens.push(match chars[i] == '|' && len == 1 {
                true => Token::Pipe(span),
                false => Token::Operator(span),
            });
            i += len;
        } else if chars[i] == '#' {
            tokens.push(Token::Operator(i..chars.len()));
            break;
        } else {
            let word = word_at(&chars, i)?;
            i = word.span.end;
            tokens.push(Token::Word(word));
        }
    }
    Ok(tokens)
}

/// The length of the operator `chars` start with, if they start with one.
fn operator_at(chars: &[char]) -> Option<usize> {
    OPERATORS
        .iter()
        .map(|operator| operator.chars().collect::<Vec<char>>())
        .find(|operator| chars.starts_with(operator))
        .map(|operator| operator.len())
}

/// The word starting at `start`, which is not a space or an operator.
fn word_at(chars: &[char], start: usize) -> Result<Word, String> {
    let mut value = String::new();
    let mut expands = false;
    let mut closed_by_quote = false;
    let mut i = start;
    while i < chars.len()
        && chars[i] != ' '
        && chars[i] != '\t'
        && operator_at(&chars[i..]).is_none()
    {
        let c = chars[i];
        closed_by_quote = false;
        match c {
            '\'' => {
                let end = find(chars, i + 1, '\'')?;
                value.extend(&chars[i + 1..end]);
                i = end + 1;
                closed_by_quote = true;
            }
            '"' => {
                i += 1;
                loop {
                    match chars.get(i) {
                        None => return Err(UNCLOSED.to_owned()),
                        Some('"') => break,
                        Some('\\') if chars.get(i + 1).is_some_and(|c| "$`\"\\\n".contains(*c)) => {
                            value.push(chars[i + 1]);
                            i += 2;
                        }
                        Some('$' | '`') => {
                            let end = expansion_end(chars, i)?;
                            expands |= end > i + 1;
                            value.extend(&chars[i..end]);
                            i = end;
                        }
                        Some(&c) => {
                            value.push(c);
                            i += 1;
                        }
                    }
                }
                i += 1;
                closed_by_quote = true;
            }
            '\\' => {
                if let Some(&next) = chars.get(i + 1) {
                    value.push(next);
                }
                i += 2;
            }
            '$' | '`' => {
                let end = expansion_end(chars, i)?;
                expands |= end > i + 1;
                value.extend(&chars[i..end]);
                i = end;
            }
            '*' | '?' | '[' | '{' => {
                expands = true;
                value.push(c);
                i += 1;
            }
            '~' if i == start => {
                expands = true;
                value.push(c);
                i += 1;
            }
            c => {
                value.push(c);
                i += 1;
            }
        }
    }
    let end = i.min(chars.len());
    Ok(Word {
        value,
        span: start..end,
        text_end: if closed_by_quote { end - 1 } else { end },
        expands,
    })
}

/// The index of the first `c` from `from`, or that a quote isn't closed.
fn find(chars: &[char], from: usize, c: char) -> Result<usize, String> {
    chars[from.min(chars.len())..]
        .iter()
        .position(|&other| other == c)
        .map(|at| from + at)
        .ok_or_else(|| UNCLOSED.to_owned())
}

/// Where the expansion at `at`, a `$` or a backtick, ends: after a substitution, a `${…}`, or
/// the `$` itself if what follows it is not expanded, as at the end of a word. A `$` before a
/// name or a special parameter ends there too, the name read on as the word's chars.
fn expansion_end(chars: &[char], at: usize) -> Result<usize, String> {
    if chars[at] == '`' {
        return Ok(find(chars, at + 1, '`')? + 1);
    }
    match chars.get(at + 1) {
        Some('(') => substitution_end(chars, at + 1),
        Some('{') => Ok(find(chars, at + 2, '}')? + 1),
        // `$` and a name or a special parameter: the shell expands it, so it is one char wider
        // than a `$` alone, which is how the caller tells.
        Some(c) if c.is_alphanumeric() || "_?#@*!$-".contains(*c) => Ok(at + 2),
        _ => Ok(at + 1),
    }
}

/// Where the parenthesised substitution whose `(` is at `open` ends, after its `)`: parentheses
/// in it nest, and those in quotes do not count.
fn substitution_end(chars: &[char], open: usize) -> Result<usize, String> {
    let mut depth = 0;
    let mut i = open;
    while let Some(&c) = chars.get(i) {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(i + 1);
                }
            }
            '\'' => i = find(chars, i + 1, '\'')?,
            '"' => i = find(chars, i + 1, '"')?,
            '`' => i = find(chars, i + 1, '`')?,
            '\\' => i += 1,
            _ => {}
        }
        i += 1;
    }
    Err(UNCLOSED.to_owned())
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

const FILTER_LAST: &str =
    "Δ filters what a finder lists, so it can only be the last command in the line";

/// What `line` runs and filters with, or what is wrong with it.
pub(crate) fn parse(line: &str) -> Result<Parsed, String> {
    let tokens = lex(line)?;
    let stages: Vec<&[Token]> = tokens
        .split(|token| matches!(token, Token::Pipe(_)))
        .collect();
    let (last, before) = stages.split_last().expect("split gives a stage");
    if before.iter().any(|stage| filter_name(stage).is_some()) {
        return Err(FILTER_LAST.to_owned());
    }
    let chars: Vec<char> = line.chars().collect();
    let (command_end, filter) = match filter_name(last) {
        Some(name) => {
            // What is before the pipe the filter follows.
            let end = tokens
                .iter()
                .rev()
                .find_map(|token| match token {
                    Token::Pipe(span) => Some(span.start),
                    _ => None,
                })
                .unwrap_or(0);
            (end, Some(filter(&last[name..], chars.len())?))
        }
        None => (chars.len(), None),
    };
    let command: String = chars[..command_end]
        .iter()
        .collect::<String>()
        .trim()
        .to_owned();
    let command_tokens = &tokens[..tokens
        .iter()
        .position(|token| token_start(token) >= command_end)
        .unwrap_or(tokens.len())];
    let words = command_tokens
        .iter()
        .map(|token| match token {
            Token::Word(word) if !word.expands => Some(word.clone()),
            _ => None,
        })
        .collect::<Option<Vec<Word>>>()
        .filter(|words| !words.is_empty());
    Ok(Parsed {
        command,
        words,
        filter,
    })
}

fn token_start(token: &Token) -> usize {
    match token {
        Token::Word(word) => word.span.start,
        Token::Pipe(span) | Token::Operator(span) => span.start,
    }
}

/// How many words name the filter at the start of `stage`, if it starts with it: `Δ`, `∆`
/// (which macOS's option+j types), or `delta tui filter`.
fn filter_name(stage: &[Token]) -> Option<usize> {
    let values: Vec<&str> = stage
        .iter()
        .take(3)
        .map_while(|token| match token {
            Token::Word(word) => Some(word.value.as_str()),
            _ => None,
        })
        .collect();
    match values[..] {
        ["Δ" | "∆", ..] => Some(1),
        ["delta", "tui", "filter"] => Some(3),
        _ => None,
    }
}

/// The filter whose arguments are `arguments`, in a line `len` chars long.
fn filter(arguments: &[Token], len: usize) -> Result<Filter, String> {
    let mut words = vec![];
    for token in arguments {
        match token {
            Token::Word(word) if word.expands => {
                return Err(
                    "Δ's terms are as they are written: quote a $, backtick or glob in them"
                        .to_owned(),
                );
            }
            Token::Word(word) => words.push(word),
            _ => return Err(FILTER_LAST.to_owned()),
        }
    }
    let mut exact = false;
    let mut terms: Vec<&Word> = vec![];
    // Options come before the terms, and `--` ends them.
    let mut options = true;
    for word in words {
        match word.value.as_str() {
            "--exact" if options => exact = true,
            "--" if options => options = false,
            option if options && option.starts_with('-') && option.len() > 1 => {
                return Err(format!(
                    "Δ has no option {option}: put -- before a term starting with -"
                ));
            }
            _ => {
                options = false;
                terms.push(word);
            }
        }
    }
    Ok(Filter {
        terms: terms
            .iter()
            .map(|word| word.value.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        exact,
        stop: terms.last().map_or(len, |word| word.text_end),
    })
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
