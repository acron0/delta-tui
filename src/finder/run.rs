//! What a finder's line runs, and how. A finder runs only the app's own command, with one word
//! in place of its `{query}`, as the app's user chose that command, and commands delta tui has
//! checked only read ([`crate::commands::check`]); never any other. The word is the user's, not
//! the app's: in a command delta tui has a model of, it may be an option that runs commands, so
//! that command is checked too.

use super::line::{self, Parsed, Token};
use crate::commands::{Model, Unchecked};

/// What an app's source contains where a word of the line goes.
pub(crate) const QUERY: &str = "{query}";

/// How a command is run.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Exec {
    /// A program and its arguments, run without a shell.
    Argv(Vec<String>),
    /// An app's source run by `sh -c`, with `args` as its positional parameters.
    Script { script: String, args: Vec<String> },
    /// Nothing: an app's command whose query is empty has nothing to search for, and lists
    /// nothing.
    Nothing,
}

/// A command a finder's line runs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Job {
    /// The command as the line has it: the list is the line's output while the line has it.
    pub(crate) text: String,
    pub(crate) exec: Exec,
    /// What delta tui knows of what it prints.
    pub(crate) model: Option<Model>,
}

/// Why a finder won't run a line.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Refusal {
    /// What is wrong with the line, as [`line::parse`] says: a quote not closed, or the
    /// filter not last.
    Line(String),
    /// Its command is a pipeline.
    Pipeline,
    /// Its command uses the shell's syntax: the first token of it, as written (`*`, `$`, `>`).
    Shell(String),
    /// Its command fails the check.
    Unchecked(Unchecked),
}

impl Refusal {
    /// What a finder says of a line it won't run, in the list and on enter alike: what is
    /// wrong, without the command, which the line shows; and, where the user's shell would
    /// run the line, to run it there.
    pub(crate) fn message(&self) -> String {
        let (why, in_shell) = match self {
            Refusal::Line(why) => (why.clone(), false),
            Refusal::Pipeline => (
                "piping to an arbitrary command is not supported".to_owned(),
                true,
            ),
            Refusal::Shell(token) => (format!("it uses the shell's {token}"), true),
            Refusal::Unchecked(Unchecked::Program) => (
                format!(
                    "the only recognized executables are {}",
                    crate::commands::modelled()
                ),
                true,
            ),
            Refusal::Unchecked(Unchecked::UnknownOption { program, option }) => (
                format!("delta tui doesn't know {program}'s option {option}"),
                true,
            ),
            Refusal::Unchecked(Unchecked::SideEffect(side_effect)) => (
                format!(
                    "{}'s {} {}",
                    side_effect.program,
                    side_effect.option,
                    side_effect.does()
                ),
                true,
            ),
            Refusal::Unchecked(Unchecked::Config(why)) => (why.clone(), true),
            Refusal::Unchecked(Unchecked::Wrong(why) | Unchecked::Unread(why)) => {
                (why.clone(), false)
            }
        };
        match in_shell {
            true => format!("Won't run: {why}. Run it in your shell"),
            false => format!("Won't run: {why}"),
        }
    }
}

/// The job `parsed`'s command is, if a finder may run it, where `source` is the app's source:
/// none if the line has no command; or why it may not.
pub(crate) fn live(parsed: &Parsed, source: &str) -> Result<Option<Job>, Refusal> {
    if parsed.command.is_empty() {
        return Ok(None);
    }
    if let Some(job) = app_job(parsed, source) {
        return job.map(Some);
    }
    let words = parsed
        .words
        .as_ref()
        .ok_or_else(|| shell_syntax(&parsed.tokens))?;
    let argv: Vec<String> = words.iter().map(|word| word.value.clone()).collect();
    let checked = crate::commands::check(&argv).map_err(Refusal::Unchecked)?;
    Ok(Some(Job {
        text: parsed.command.clone(),
        exec: Exec::Argv(checked.argv),
        model: Some(checked.model),
    }))
}

/// Why a command of `tokens`, which are not words alone that the shell gives as they are, won't
/// run: the first of them that is not, a pipe or the shell's syntax.
fn shell_syntax<'a>(tokens: impl IntoIterator<Item = &'a Token>) -> Refusal {
    let token = tokens.into_iter().find_map(|token| match token {
        Token::Word(word) => word.expands.map(String::from),
        Token::Pipe(_) => Some("|".to_owned()),
        Token::Operator { text, .. } if text.starts_with('#') => Some("#".to_owned()),
        Token::Operator { text, .. } if text == "\n" => Some("newline".to_owned()),
        Token::Operator { text, .. } => Some(text.clone()),
    });
    match token.as_deref() {
        Some("|") => Refusal::Pipeline,
        Some(token) => Refusal::Shell(token.to_owned()),
        None => unreachable!("a command with no words that expand has words to run"),
    }
}

/// Whether `token`, of `source`, is its `{query}`.
fn is_query(token: &Token, source: &[char]) -> bool {
    matches!(token, Token::Word(word) if source[word.span.clone()].iter().copied().eq(QUERY.chars()))
}

/// The job of the app's command `source` if `parsed`'s command is it, with one word in place of
/// its `{query}`: one that lists nothing if that word is empty or missing, as then there is
/// nothing to search for; or why it may not run, if the command the word is in has a model and
/// fails the check with it. None if `parsed`'s command is something else.
fn app_job(parsed: &Parsed, source: &str) -> Option<Result<Job, Refusal>> {
    let template = line::lex(source).ok()?;
    let source_chars: Vec<char> = source.chars().collect();
    let command = &parsed.tokens;
    let same =
        |a: &[Token], b: &[Token]| a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.same_as(b));
    let query = match template
        .iter()
        .position(|token| is_query(token, &source_chars))
    {
        None if same(&template, command) => None,
        None => return None,
        Some(at) => {
            let (before, after) = (&template[..at], &template[at + 1..]);
            let given = match command.len() {
                // The word is missing.
                n if n + 1 == template.len() => None,
                n if n == template.len() => match &command[at] {
                    Token::Word(word) if word.expands.is_none() => Some(word.value.clone()),
                    _ => return None,
                },
                _ => return None,
            };
            let rest = at + usize::from(given.is_some());
            if !same(before, &command[..at]) || !same(after, &command[rest..]) {
                return None;
            }
            match given {
                Some(query) if !query.is_empty() => Some((at, query)),
                _ => {
                    return Some(Ok(Job {
                        text: parsed.command.clone(),
                        exec: Exec::Nothing,
                        model: None,
                    }));
                }
            }
        }
    };
    let checked = match &query {
        Some((at, query)) => match checked_query(&template, &source_chars, *at, query) {
            Ok(checked) => checked,
            Err(why) => return Some(Err(why)),
        },
        None => None,
    };
    let query = query.map(|(_, query)| query);
    // A source that is only words runs without a shell; any other is the user's script, given
    // the query as its first parameter, so that the shell never reads what is typed.
    let words: Option<Vec<String>> = template
        .iter()
        .map(|token| match token {
            _ if is_query(token, &source_chars) => query.clone(),
            Token::Word(word) if word.expands.is_none() => Some(word.value.clone()),
            _ => None,
        })
        .collect();
    let (exec, model) = match (words, checked) {
        // What is checked is what runs: rg's config is given in the argv the check made.
        (Some(_), Some(checked)) => (Exec::Argv(checked.argv), Some(checked.model)),
        (Some(argv), None) => {
            let argv = crate::commands::numbered(&argv);
            let model = crate::commands::model(&argv).and_then(Result::ok);
            (Exec::Argv(argv), model)
        }
        (None, _) => (
            Exec::Script {
                script: source.replacen(QUERY, "\"$1\"", 1),
                args: query.into_iter().collect(),
            },
            None,
        ),
    };
    Some(Ok(Job {
        text: parsed.command.clone(),
        exec,
        model,
    }))
}

/// The check of the command of `template`, an app's source, that its `{query}`, the token at
/// `at`, is in, with `query` in its place, if delta tui has a model of that command's program;
/// or why it may not run: it fails the check, or uses the shell's syntax, which delta tui
/// doesn't check.
fn checked_query(
    template: &[Token],
    source: &[char],
    at: usize,
    query: &str,
) -> Result<Option<crate::commands::Checked>, Refusal> {
    let ends = |token: &Token| !matches!(token, Token::Word(_));
    let start = template[..at].iter().rposition(ends).map_or(0, |i| i + 1);
    let end = template[at..]
        .iter()
        .position(ends)
        .map_or(template.len(), |i| at + i);
    let command = &template[start..end];
    let words: Option<Vec<String>> = command
        .iter()
        .map(|token| match token {
            _ if is_query(token, source) => Some(query.to_owned()),
            Token::Word(word) if word.expands.is_none() => Some(word.value.clone()),
            _ => None,
        })
        .collect();
    let Some(argv) = words else {
        let modelled = matches!(
            command.first(),
            Some(Token::Word(word))
                if word.expands.is_none() && crate::commands::program(&word.value).is_some()
        );
        return match modelled {
            true => Err(shell_syntax(
                command.iter().filter(|token| !is_query(token, source)),
            )),
            false => Ok(None),
        };
    };
    if crate::commands::model(&argv).is_none() {
        return Ok(None);
    }
    crate::commands::check(&argv)
        .map(Some)
        .map_err(Refusal::Unchecked)
}

/// Where tab stops the text cursor in `parsed`'s line, whose app's source is `source`: at the
/// end of the search pattern, as the command's model has it, or of the word in place of the
/// app's `{query}`, and of the filter's terms.
pub(crate) fn stops(parsed: &Parsed, source: &str) -> Vec<usize> {
    let mut stops = vec![];
    if let Some(words) = &parsed.words {
        let argv: Vec<String> = words.iter().map(|word| word.value.clone()).collect();
        if let Some(Ok(model)) = crate::commands::model(&argv)
            && let Some(at) = model.pattern
        {
            stops.push(words[at].text_end);
        }
    }
    if let (Ok(template), Some(_)) = (line::lex(source), app_job(parsed, source)) {
        let source_chars: Vec<char> = source.chars().collect();
        if let Some(at) = template
            .iter()
            .position(|token| is_query(token, &source_chars))
            && let Some(Token::Word(word)) = parsed.tokens.get(at)
        {
            stops.push(word.text_end);
        }
    }
    if let Some(filter) = &parsed.filter {
        stops.push(filter.stop);
    }
    stops.sort_unstable();
    stops.dedup();
    stops
}

/// What is wrong with `source` as an app's source, if anything: a comment, which the line's
/// filter would be part of; a `{query}` that is not a word of its own, or more than one.
pub(crate) fn source_error(source: &str) -> Option<String> {
    let comment = line::lex(source).is_ok_and(|tokens| {
        tokens
            .iter()
            .any(|token| matches!(token, Token::Operator { text, .. } if text.starts_with('#')))
    });
    if comment {
        return Some("its source can't end in a comment: remove it".to_owned());
    }
    let count = source.matches(QUERY).count();
    if count == 0 {
        return None;
    }
    let source_chars: Vec<char> = source.chars().collect();
    let words = line::lex(source).map_or(0, |tokens| {
        tokens
            .iter()
            .filter(|token| is_query(token, &source_chars))
            .count()
    });
    (count > 1 || words != 1).then(|| {
        "{query} must be in its source once, as a word of its own: put spaces around it".to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live_job(line: &str, source: &str) -> Result<Option<Job>, Refusal> {
        live(&line::parse(line).unwrap(), source)
    }

    #[test]
    fn an_apps_command_with_one_word_for_its_query_runs_live_without_a_shell() {
        let job = live_job(
            "printf '%s\\n' 'a b' | delta filter x",
            "printf '%s\\n' {query}",
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            job.exec,
            Exec::Argv(vec!["printf".into(), "%s\\n".into(), "a b".into()])
        );
    }

    #[test]
    fn an_apps_script_is_given_its_query_as_a_parameter() {
        let job = live_job("ls zz-$x* | head | delta filter x", "ls zz-$x* | head")
            .unwrap()
            .unwrap();
        assert_eq!(
            job.exec,
            Exec::Script {
                script: "ls zz-$x* | head".into(),
                args: vec![]
            }
        );
        let job = live_job(
            "gh issue list --search 'a b' | head",
            "gh issue list --search {query} | head",
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            job.exec,
            Exec::Script {
                script: "gh issue list --search \"$1\" | head".into(),
                args: vec!["a b".into()]
            }
        );
    }

    /// The word in place of `{query}` is the user's, not the app's: where it is an option of a
    /// program delta tui has a model of, it must pass the check as any other line does.
    #[test]
    fn an_apps_command_with_a_query_that_runs_commands_never_runs_live() {
        for (line, source) in [
            ("rg --pre=sh", "rg {query}"),
            ("rg --pre=sh zz-a.txt", "rg {query} zz-a.txt"),
            ("rg --pre=sh | head", "rg {query} | head"),
            (
                "git grep -n --open-files-in-pager=sh",
                "git grep -n {query}",
            ),
        ] {
            assert!(live_job(line, source).is_err(), "{line}");
        }
    }

    #[test]
    fn an_apps_command_of_a_modelled_program_with_a_query_that_only_reads_runs_live() {
        let job = live_job("git grep -n zz", "git grep -n {query}")
            .unwrap()
            .unwrap();
        assert_eq!(
            job.exec,
            Exec::Argv(vec!["git".into(), "grep".into(), "-n".into(), "zz".into()])
        );
        assert!(job.model.is_some());
        let job = live_job("git grep -n zz | head", "git grep -n {query} | head")
            .unwrap()
            .unwrap();
        assert_eq!(
            job.exec,
            Exec::Script {
                script: "git grep -n \"$1\" | head".into(),
                args: vec!["zz".into()]
            }
        );
    }

    /// A git grep without `-n` runs with it, whether it is the app's source or any other line
    /// passing the check; the job's text is the line as typed.
    #[test]
    fn a_git_grep_without_line_numbers_runs_with_them() {
        let numbered = Exec::Argv(["git", "grep", "-n", "zz"].map(String::from).to_vec());
        for source in ["git grep {query}", "git grep zz", "rg {query}"] {
            let job = live_job("git grep zz", source).unwrap().unwrap();
            assert_eq!(job.exec, numbered, "{source}");
            assert_eq!(job.text, "git grep zz", "{source}");
            assert_eq!(job.model.unwrap().pattern, Some(3), "{source}");
        }
    }

    #[test]
    fn an_apps_command_with_its_query_empty_lists_nothing() {
        for line in ["gh issue list --search ''", "gh issue list --search"] {
            let job = live_job(line, "gh issue list --search {query}")
                .unwrap()
                .unwrap();
            assert_eq!(job.exec, Exec::Nothing, "{line}");
        }
    }

    #[test]
    fn a_line_without_a_command_has_nothing_to_run() {
        assert_eq!(live_job("", "x"), Ok(None));
        assert_eq!(live_job("delta filter ab", "x"), Ok(None));
    }

    #[test]
    fn any_other_command_runs_live_only_if_it_passes_the_check() {
        assert!(live_job("printf x a b", "printf x {query}").is_err());
        assert!(live_job("ls | head", "x").is_err());
        assert!(live_job("ls src", "x").unwrap().is_some());
    }

    /// A line using the shell's syntax won't run, and what is said of it is the first token of
    /// that syntax, as written; a pipe before any other is a pipeline.
    #[test]
    fn a_line_using_the_shells_syntax_says_the_first_token_of_it() {
        for (line, token) in [
            ("ls ~/x", "~"),
            ("ls `pwd`", "`"),
            ("ls \"$x\" *.rs", "$"),
            ("ls && ls", "&&"),
            ("ls 2>&1", ">&"),
            ("ls # all", "#"),
            ("ls *.rs | head", "*"),
        ] {
            assert_eq!(
                live_job(line, "x"),
                Err(Refusal::Shell(token.to_owned())),
                "{line}"
            );
        }
        assert_eq!(live_job("ls | head > x", "x"), Err(Refusal::Pipeline));
        assert_eq!(
            live_job("rg foo *.rs", "rg {query} *.rs").map(|_| ()),
            Err(Refusal::Shell("*".to_owned()))
        );
    }

    #[test]
    fn a_sources_query_is_a_word_of_its_own_once() {
        assert_eq!(source_error("rg -e {query}"), None);
        assert_eq!(source_error("rg"), None);
        assert!(source_error("rg --regexp={query}").is_some());
        assert!(source_error("rg '{query}'").is_some());
        assert!(source_error("rg {query} {query}").is_some());
        assert!(source_error("ls # all").is_some());
        assert_eq!(source_error("ls '#'"), None);
    }
}
