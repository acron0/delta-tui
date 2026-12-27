//! What a finder's line runs: how its command is run, and whether it runs again as the line is
//! edited, without enter. It does if delta tui has checked that it only reads
//! ([`crate::commands::check`]), or if it is the app's own command with one word in place of its
//! `{query}`, as the app's user chose that command. Any other command runs when enter is
//! pressed, by the user's shell.

use super::line::{self, Parsed, Token};
use crate::commands::Model;

/// What an app's source contains where a word of the line goes.
pub(crate) const QUERY: &str = "{query}";

/// How a command is run.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Exec {
    /// A program and its arguments, run without a shell.
    Argv(Vec<String>),
    /// A script run by `shell -c`, with `args` as its positional parameters.
    Script {
        shell: String,
        script: String,
        args: Vec<String>,
    },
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
    /// Whether it runs again without enter, as the line is edited or the finder comes back into
    /// view.
    pub(crate) live: bool,
    /// What delta tui knows of what it prints.
    pub(crate) model: Option<Model>,
}

/// The job `parsed`'s command is, if it may run without enter, where `source` is the app's
/// source: none if the line has no command; or why it may not.
pub(crate) fn live(parsed: &Parsed, source: &str) -> Result<Option<Job>, String> {
    if parsed.command.is_empty() {
        return Ok(None);
    }
    if let Some(job) = app_job(parsed, source) {
        return Ok(Some(job));
    }
    let words = parsed.words.as_ref().ok_or_else(|| {
        format!(
            "{} uses the shell's syntax, which delta tui doesn't check",
            parsed.command
        )
    })?;
    let argv: Vec<String> = words.iter().map(|word| word.value.clone()).collect();
    let checked = crate::commands::check(&argv)?;
    Ok(Some(Job {
        text: parsed.command.clone(),
        exec: Exec::Argv(checked.argv),
        live: true,
        model: Some(checked.model),
    }))
}

/// The job enter runs for `parsed`: as [`live`] has it, or, if it may not run without enter,
/// the line's command run by the user's shell.
pub(crate) fn entered(parsed: &Parsed, source: &str) -> Option<Job> {
    live(parsed, source).unwrap_or_else(|_| {
        Some(Job {
            text: parsed.command.clone(),
            exec: Exec::Script {
                shell: user_shell(),
                script: parsed.command.clone(),
                args: vec![],
            },
            live: false,
            model: None,
        })
    })
}

/// The user's shell, `$SHELL`, else `sh`.
fn user_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|shell| !shell.is_empty())
        .unwrap_or_else(|| "sh".to_owned())
}

/// Whether `token`, of `source`, is its `{query}`.
fn is_query(token: &Token, source: &[char]) -> bool {
    matches!(token, Token::Word(word) if source[word.span.clone()].iter().copied().eq(QUERY.chars()))
}

/// The job of the app's command `source` if `parsed`'s command is it, with one word in place of
/// its `{query}`: one that lists nothing if that word is empty or missing, as then there is
/// nothing to search for. None if `parsed`'s command is something else.
fn app_job(parsed: &Parsed, source: &str) -> Option<Job> {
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
                    Token::Word(word) if !word.expands => Some(word.value.clone()),
                    _ => return None,
                },
                _ => return None,
            };
            let rest = at + usize::from(given.is_some());
            if !same(before, &command[..at]) || !same(after, &command[rest..]) {
                return None;
            }
            match given {
                Some(query) if !query.is_empty() => Some(query),
                _ => {
                    return Some(Job {
                        text: parsed.command.clone(),
                        exec: Exec::Nothing,
                        live: true,
                        model: None,
                    });
                }
            }
        }
    };
    // A source that is only words runs without a shell; any other is the user's script, given
    // the query as its first parameter, so that the shell never reads what is typed.
    let words: Option<Vec<String>> = template
        .iter()
        .map(|token| match token {
            _ if is_query(token, &source_chars) => query.clone(),
            Token::Word(word) if !word.expands => Some(word.value.clone()),
            _ => None,
        })
        .collect();
    let (exec, model) = match words {
        Some(argv) => {
            let model = crate::commands::model(&argv).and_then(Result::ok);
            (Exec::Argv(argv), model)
        }
        None => (
            Exec::Script {
                shell: "sh".to_owned(),
                script: source.replacen(QUERY, "\"$1\"", 1),
                args: query.into_iter().collect(),
            },
            None,
        ),
    };
    Some(Job {
        text: parsed.command.clone(),
        exec,
        live: true,
        model,
    })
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

    fn live_job(line: &str, source: &str) -> Result<Option<Job>, String> {
        live(&line::parse(line).unwrap(), source)
    }

    #[test]
    fn an_apps_command_with_one_word_for_its_query_runs_live_without_a_shell() {
        let job = live_job("printf '%s\\n' 'a b' | Δ x", "printf '%s\\n' {query}")
            .unwrap()
            .unwrap();
        assert_eq!(
            job.exec,
            Exec::Argv(vec!["printf".into(), "%s\\n".into(), "a b".into()])
        );
        assert!(job.live);
    }

    #[test]
    fn an_apps_script_is_given_its_query_as_a_parameter() {
        let job = live_job("ls zz-$x* | head | Δ x", "ls zz-$x* | head")
            .unwrap()
            .unwrap();
        assert_eq!(
            job.exec,
            Exec::Script {
                shell: "sh".into(),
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
                shell: "sh".into(),
                script: "gh issue list --search \"$1\" | head".into(),
                args: vec!["a b".into()]
            }
        );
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
        assert_eq!(live_job("Δ ab", "x"), Ok(None));
    }

    #[test]
    fn any_other_command_runs_live_only_if_it_passes_the_check() {
        assert!(live_job("printf x a b", "printf x {query}").is_err());
        assert!(live_job("ls | head", "x").is_err());
        assert!(live_job("ls src", "x").unwrap().unwrap().live);
    }

    #[test]
    fn enter_runs_a_command_that_does_not_pass_by_the_users_shell() {
        let parsed = line::parse("make 2>&1 | Δ x").unwrap();
        let job = entered(&parsed, "x").unwrap();
        assert!(!job.live);
        assert!(matches!(job.exec, Exec::Script { ref script, .. } if script == "make 2>&1"));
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
