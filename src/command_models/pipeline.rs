//! Live pipelines: a first command piped through any number of commands, each one delta tui has
//! a command model of, checked stage by stage. A command reads what is piped to it unless it is
//! given files: the first must not, and each after a pipe must. A command after a pipe keeps the
//! rows piped to it as they were (sort, head, grep) or changes them (cut, wc), leaving what they
//! are to be decided by the first rows, as an unknown command's are; what the rows are at the end
//! decides what the pipeline app does with them.

use super::data::{CommandModels, Prints};
use super::{CommandModel, Output, Program, Unchecked, grep, parse, rg};

/// Why a pipeline may not run without the user's say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Unpiped {
    /// Its first command is one delta tui has no command model of.
    Unknown,
    /// Its first command, `program`, reads what is piped to it, so it would wait for input that
    /// never comes.
    ReadsPipe(String),
    /// A command after a pipe is one delta tui has no command model of.
    NoModel,
    /// A command after a pipe, `program`, ignores what is piped to it: it never reads it, or it
    /// reads files here.
    IgnoresPipe { program: String, reads_files: bool },
    /// A command fails the check.
    Stage(Unchecked),
}

/// A pipeline that runs without the user's say, as each command in it only reads: the argv of
/// each command to run, and what the pipeline prints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CheckedPipeline {
    pub(crate) stages: Vec<Vec<String>>,
    pub(crate) model: CommandModel,
}

/// `stages`, a pipeline's commands, checked to only read, with `models`, the models written as
/// config; or why they may not run. The first is checked as [`super::check`] checks a command
/// (a command alone is returned as that check returns it); each other must read what is piped to
/// it. A source printing search results is given line numbers where the rows at the end are
/// search results, so that each has a line to go to.
pub(crate) fn check(
    stages: &[Vec<String>],
    models: &CommandModels,
) -> Result<CheckedPipeline, Unpiped> {
    checked(stages, models, &super::rg_config())
}

/// [`check`], with rg's config file's text, if there is one.
fn checked(
    stages: &[Vec<String>],
    models: &CommandModels,
    rg_config: &Option<Result<String, String>>,
) -> Result<CheckedPipeline, Unpiped> {
    let (first, piped) = stages.split_first().expect("a pipeline has a command");
    // git is modelled, but not every one of its subcommands.
    let checked_first = |numbering| {
        first_checked(first, models, rg_config, numbering).map_err(|why| match why {
            Unpiped::Unknown if super::program(&first[0]) == Some("git") => {
                Unpiped::Stage(Unchecked::Subcommand)
            }
            why => why,
        })
    };
    if piped.is_empty() {
        let (argv, model) = checked_first(true)?;
        return Ok(CheckedPipeline {
            stages: vec![argv],
            model,
        });
    }
    let (first_argv, first_model) = checked_first(false)?;
    let mut output = first_model.output;
    let mut base = first_model.base.clone();
    let mut checked = vec![first_argv];
    for command in piped {
        let (argv, prints) = piped_checked(command, models, rg_config)?;
        if let Some(prints) = prints {
            output = prints;
            base = None;
        }
        checked.push(argv);
    }
    if output == Output::Matches && first_model.output == Output::Matches {
        let numbered = numbered(first);
        if numbered != *first {
            checked[0] = first_checked(&numbered, models, rg_config, false)?.0;
        }
    }
    Ok(CheckedPipeline {
        stages: checked,
        model: CommandModel {
            base,
            ..CommandModel::new(output)
        },
    })
}

/// `argv` checked as a command alone, with `models`: what runs and what it prints, if it only
/// reads, or `None` if delta tui has no model of it; else why it may not run.
pub(crate) fn check_alone(
    argv: &[String],
    models: &CommandModels,
) -> Result<Option<(Vec<String>, CommandModel)>, Unchecked> {
    match first_checked(argv, models, &super::rg_config(), true) {
        Ok(checked) => Ok(Some(checked)),
        Err(Unpiped::Stage(why)) => Err(why),
        // A command that reads what is piped to it reads nothing alone, but its options are
        // checked.
        Err(Unpiped::ReadsPipe(_)) => match data_model(argv, models) {
            Some(model) => model.check(argv).map(|model| Some((argv.to_vec(), model))),
            None => Ok(None),
        },
        Err(Unpiped::Unknown) => Ok(None),
        Err(Unpiped::NoModel | Unpiped::IgnoresPipe { .. }) => {
            unreachable!("only a command after a pipe ignores it")
        }
    }
}

/// The model in `models` of `argv`'s program, if it has one.
fn data_model<'a>(
    argv: &[String],
    models: &'a CommandModels,
) -> Option<&'a super::data::DataCommandModel> {
    models.get(super::program(argv.first()?)?)
}

/// `argv`, the first command of a pipeline, checked: what runs and what it prints, given line
/// numbers if it is a grep that needs them and `numbering`.
fn first_checked(
    argv: &[String],
    models: &CommandModels,
    rg_config: &Option<Result<String, String>>,
    numbering: bool,
) -> Result<(Vec<String>, CommandModel), Unpiped> {
    if super::model(argv).is_some() {
        let argv = match numbering {
            true => super::numbered(argv),
            false => argv.to_vec(),
        };
        let checked = super::checked_as_given(&argv, rg_config.clone()).map_err(Unpiped::Stage)?;
        return Ok((checked.argv, checked.model));
    }
    match data_model(argv, models) {
        Some(model) if model.reads_pipe(argv) => Err(Unpiped::ReadsPipe(model_program(argv))),
        Some(model) => model
            .check(argv)
            .map(|model| (argv.to_vec(), model))
            .map_err(Unpiped::Stage),
        None => Err(Unpiped::Unknown),
    }
}

/// The program `argv` runs, as the user wrote it.
fn model_program(argv: &[String]) -> String {
    super::program(&argv[0]).unwrap_or(&argv[0]).to_owned()
}

/// `argv`, a command after a pipe, checked: what runs, and what it makes the rows, if not what
/// they were.
fn piped_checked(
    argv: &[String],
    models: &CommandModels,
    rg_config: &Option<Result<String, String>>,
) -> Result<(Vec<String>, Option<Output>), Unpiped> {
    let ignores = |reads_files| Unpiped::IgnoresPipe {
        program: model_program(argv),
        reads_files,
    };
    if super::model(argv).is_some() {
        let table = match super::program(&argv[0]) {
            Some("rg") => &rg::RG,
            Some("grep") => &grep::GREP,
            _ => return Err(ignores(false)),
        };
        let checked = super::checked_as_given(argv, rg_config.clone()).map_err(Unpiped::Stage)?;
        let prints = reading_pipe(table, &checked.argv).ok_or_else(|| ignores(true))?;
        return Ok((checked.argv, prints));
    }
    match data_model(argv, models) {
        Some(model) if !model.reads_pipe(argv) => Err(ignores(true)),
        Some(model) => {
            model.check(argv).map_err(Unpiped::Stage)?;
            let prints = match model.prints() {
                Prints::Rows => None,
                Prints::Paths => Some(Output::Paths),
                Prints::Matches => Some(Output::Matches),
                Prints::Any => Some(Output::Any),
            };
            Ok((argv.to_vec(), prints))
        }
        None => Err(Unpiped::NoModel),
    }
}

/// rg's options that change the rows it filters, or make it print something else.
const RG_CHANGES_ROWS: [&str; 34] = [
    "-n",
    "-b",
    "-H",
    "-o",
    "-c",
    "-l",
    "-q",
    "-A",
    "-B",
    "-C",
    "--color",
    "--help",
    "--column",
    "-r",
    "--count-matches",
    "--files-without-match",
    "--json",
    "--vimgrep",
    "--heading",
    "-0",
    "-p",
    "--colors",
    "--trim",
    "-M",
    "--max-columns-preview",
    "--stats",
    "--type-list",
    "-V",
    "--null-data",
    "--field-context-separator",
    "--field-match-separator",
    "--context-separator",
    "--include-zero",
    "--hyperlink-format",
];

/// grep's options that change the rows it filters, or make it print something else, with its
/// context options `-0` to `-9`.
const GREP_CHANGES_ROWS: [&str; 19] = [
    "-n", "-b", "-H", "-o", "-c", "-l", "-L", "-q", "-A", "-B", "-C", "--color", "--help", "-V",
    "--label", "-Z", "-z", "-T", "-u",
];

/// What rg or grep, `table`, given `argv`, makes the rows piped to it, if it reads them: `None`
/// if it searches files; `Some(None)` if it keeps them as they were, `Some(Some(Any))` if it
/// changes them.
fn reading_pipe(table: &Program, argv: &[String]) -> Option<Option<Output>> {
    let parsed = parse(table, argv, 1).ok()?;
    let (_, files) = parsed.searching(Output::Matches);
    let searches_files = !files.is_empty()
        || parsed.has("--files")
        || (table.name == "grep"
            && (parsed.has("-r")
                || parsed.has("-R")
                || parsed.value("-d").is_some_and(|action| action == "recurse")));
    if searches_files {
        return None;
    }
    let changes_rows = |name: &str| match table.name {
        "grep" => {
            GREP_CHANGES_ROWS.contains(&name)
                || (name.len() == 2 && name.as_bytes()[1].is_ascii_digit())
        }
        _ => RG_CHANGES_ROWS.contains(&name),
    };
    let changes = parsed
        .given
        .iter()
        .any(|(opt, _)| opt.names().any(changes_rows));
    Some(changes.then_some(Output::Any))
}

/// `argv`, a source printing search results, given line numbers if it has none: grep and git grep
/// as a command alone are ([`super::numbered`]), and rg too, which a pipeline app otherwise has
/// delta run.
fn numbered(argv: &[String]) -> Vec<String> {
    if super::program(&argv[0]) != Some("rg") {
        return super::numbered(argv);
    }
    let Ok(parsed) = parse(&rg::RG, argv, 1) else {
        return argv.to_vec();
    };
    if ["-n", "-N"].iter().any(|option| parsed.has(option)) {
        return argv.to_vec();
    }
    let mut argv = argv.to_vec();
    argv.insert(1, "-n".to_owned());
    argv
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn shipped() -> CommandModels {
        let defaults: crate::config::GeneralConfig = figment::Figment::from(
            <figment::providers::Toml as figment::providers::Format>::string(
                crate::config::DEFAULT_CONFIG,
            ),
        )
        .extract_inner("general")
        .unwrap();
        let (models, errors) = CommandModels::of(&defaults.command_models);
        assert_eq!(errors, Vec::<String>::new());
        models
    }

    fn stages(line: &str) -> Vec<Vec<String>> {
        line.split(" | ")
            .map(|stage| shell_words::split(stage).unwrap())
            .collect()
    }

    fn checked(line: &str) -> Result<CheckedPipeline, Unpiped> {
        super::checked(&stages(line), &shipped(), &None)
    }

    fn output(line: &str) -> Output {
        checked(line)
            .unwrap_or_else(|why| panic!("{line}: {why:?}"))
            .model
            .output
    }

    #[test]
    fn a_filter_that_keeps_rows_keeps_what_they_are() {
        assert_eq!(output("rg foo | sort -r | head -n 3"), Output::Matches);
        assert_eq!(output("fd | sort | head -n 3"), Output::Paths);
        assert_eq!(output("fd | grep -v x"), Output::Paths);
        assert_eq!(output("fd | rg -i x"), Output::Paths);
    }

    #[test]
    fn a_filter_that_changes_rows_leaves_what_they_are_to_their_first_rows() {
        assert_eq!(output("rg foo | cut -c1-5"), Output::Any);
        assert_eq!(output("fd | grep -n x"), Output::Any);
        assert_eq!(output("fd | rg -o x"), Output::Any);
        assert_eq!(output("fd | cut -c1-5 | sort"), Output::Any);
    }

    #[test]
    fn a_source_of_search_results_is_given_line_numbers_where_they_stay_search_results() {
        for (line, runs) in [
            ("rg foo | sort", "rg -n foo"),
            ("rg -N foo | sort", "rg -N foo"),
            ("grep -r foo . | sort", "grep -n -r foo ."),
            ("git grep foo | sort", "git grep -n foo"),
            ("rg foo | cut -c1-5", "rg foo"),
        ] {
            assert_eq!(
                checked(line).unwrap().stages[0],
                shell_words::split(runs).unwrap(),
                "{line}"
            );
        }
    }

    /// The filters delta tui ships, each keeping rows or changing them, with only the options
    /// that GNU's and BSD's versions both have, and no files to read or write.
    #[test]
    fn the_shipped_filters_keep_rows_or_change_them() {
        for (line, prints) in [
            ("fd | sort -rn -k 2 -t :", Output::Paths),
            ("fd | uniq -i", Output::Paths),
            ("fd | head -n 2", Output::Paths),
            ("fd | tail -n 2", Output::Paths),
            ("fd | tail -n +2", Output::Paths),
            ("fd | cut -d / -f 1", Output::Any),
            ("fd | tr a-z A-Z", Output::Any),
            ("fd | tr -d a", Output::Any),
            ("fd | wc -l", Output::Any),
        ] {
            assert_eq!(output(line), prints, "{line}");
        }
        let unknown = |program: &str, option: &str| {
            Err(Unpiped::Stage(Unchecked::UnknownOption {
                program: program.to_owned(),
                option: option.to_owned(),
            }))
        };
        let argument = |program: &str, argument: &str| {
            Err(Unpiped::Stage(Unchecked::UnknownArgument {
                program: program.to_owned(),
                argument: argument.to_owned(),
            }))
        };
        assert_eq!(checked("fd | tail -f"), unknown("tail", "-f"));
        assert_eq!(checked("fd | uniq -c"), unknown("uniq", "-c"));
        assert_eq!(checked("fd | uniq a b"), argument("uniq", "a"));
        assert_eq!(checked("fd | sort x"), argument("sort", "x"));
        assert_eq!(checked("fd | wc x"), argument("wc", "x"));
    }

    /// That `program` ignores what is piped to it, as it reads files there if `reads_files`.
    fn ignores(program: &str, reads_files: bool) -> Unpiped {
        Unpiped::IgnoresPipe {
            program: program.to_owned(),
            reads_files,
        }
    }

    #[test]
    fn a_stage_that_wont_run_says_why() {
        for (line, why) in [
            ("sort x", Unpiped::ReadsPipe("sort".to_owned())),
            ("vim x | sort", Unpiped::Unknown),
            ("git commit | sort", Unpiped::Stage(Unchecked::Subcommand)),
            ("git branch", Unpiped::Stage(Unchecked::Subcommand)),
            ("fd | xargs rm", Unpiped::NoModel),
            ("fd | ls", ignores("ls", false)),
            ("fd | grep x y", ignores("grep", true)),
            ("fd | grep -r x", ignores("grep", true)),
            ("fd | rg x src", ignores("rg", true)),
            (
                "fd | sort -o x",
                Unpiped::Stage(Unchecked::UnknownOption {
                    program: "sort".to_owned(),
                    option: "-o".to_owned(),
                }),
            ),
            (
                "fd | rg --pre=sh x",
                Unpiped::Stage(Unchecked::SideEffect(super::super::SideEffect {
                    program: "rg".to_owned(),
                    option: "--pre".to_owned(),
                    changes_files: false,
                })),
            ),
        ] {
            assert_eq!(checked(line), Err(why), "{line}");
        }
    }

    #[test]
    fn a_command_alone_is_checked_as_the_check_checks_it() {
        let models = CommandModels::of(&BTreeMap::new()).0;
        for line in ["rg foo", "git grep foo", "ls src", "fd -e rs"] {
            let argv = shell_words::split(line).unwrap();
            let alone = super::checked(std::slice::from_ref(&argv), &models, &None).unwrap();
            let checked = super::super::checked(&argv, None).unwrap();
            assert_eq!(
                (alone.stages, alone.model),
                (vec![checked.argv], checked.model)
            );
        }
    }
}
