//! find, GNU's and BSD's. It prints paths. Its arguments are leading options, then the paths
//! to start from, then an expression of primaries.
//!
//! Unlike the other programs' options, a primary the model does not know is not an error:
//! find's expression grammar is open-ended (operators, tests and options, many per
//! implementation), and its other primaries only choose which paths are printed. The model
//! knows the primaries that print something other than paths or run commands, and which take
//! an argument, so that an argument is not read as a primary; an argument of a primary it does
//! not know that looks like one of those it knows (`-name -delete`) is read as that primary.

use super::{Model, Output};

/// Leading options that take the next word as their value: GNU's `-D debugopts` and BSD's
/// `-f path`. GNU's `-O<level>` is one word.
const LEADING_VALUED: [&str; 2] = ["-D", "-f"];

/// Leading options with no value: `-H`, `-L`, `-P` and BSD's `-E`, `-s`, `-x`, `-X`, `-d`.
const LEADING: [&str; 8] = ["-H", "-L", "-P", "-E", "-s", "-x", "-X", "-d"];

/// Primaries that print something other than one path per line.
const NOT_ROWS: [&str; 5] = ["-print0", "-printf", "-ls", "--help", "--version"];

/// Primaries that run commands or write files.
const RUNS: [&str; 9] = [
    "-exec", "-execdir", "-ok", "-okdir", "-delete", "-fprint", "-fprint0", "-fprintf", "-fls",
];

/// Primaries whose arguments are a command, ended by `;` or `{} +`.
const COMMANDS: [&str; 4] = ["-exec", "-execdir", "-ok", "-okdir"];

/// Primaries that take one argument (GNU's and BSD's). `-newerXY` is matched by its prefix.
const ONE_ARGUMENT: [&str; 46] = [
    "-amin",
    "-anewer",
    "-atime",
    "-Bmin",
    "-Bnewer",
    "-Btime",
    "-cmin",
    "-cnewer",
    "-context",
    "-ctime",
    "-files0-from",
    "-flags",
    "-fls",
    "-fprint",
    "-fprint0",
    "-fstype",
    "-gid",
    "-group",
    "-ilname",
    "-iname",
    "-inum",
    "-ipath",
    "-iregex",
    "-iwholename",
    "-links",
    "-lname",
    "-maxdepth",
    "-mindepth",
    "-mmin",
    "-mnewer",
    "-mtime",
    "-name",
    "-newer",
    "-path",
    "-perm",
    "-printf",
    "-regex",
    "-regextype",
    "-samefile",
    "-size",
    "-type",
    "-uid",
    "-used",
    "-user",
    "-wholename",
    "-xattrname",
];

pub(super) fn model(argv: &[String]) -> Result<Model, String> {
    let mut model = Model::new(Output::Paths);
    let mut words = argv.iter().skip(1).peekable();
    while let Some(word) = words.next_if(|w| {
        LEADING.contains(&w.as_str())
            || LEADING_VALUED.contains(&w.as_str())
            || (w.starts_with("-O") && w.len() > 2)
    }) {
        if LEADING_VALUED.contains(&word.as_str()) {
            words.next();
        }
    }
    words.next_if(|w| *w == "--");
    let mut previous = "";
    while let Some(word) = words.next() {
        let word = word.as_str();
        if NOT_ROWS.contains(&word) {
            model.output = Output::NotRows;
        }
        if RUNS.contains(&word) {
            model.runs_commands = true;
        }
        if COMMANDS.contains(&word) {
            for argument in words.by_ref() {
                if argument == ";" || (argument == "+" && previous == "{}") {
                    break;
                }
                previous = argument;
            }
        } else if word == "-fprintf" {
            words.next();
            words.next();
        } else if ONE_ARGUMENT.contains(&word)
            || (word.starts_with("-newer") && word.len() == "-newerXY".len())
        {
            words.next();
        }
        previous = word;
    }
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{ok, printing};
    use super::*;

    #[test]
    fn it_prints_paths() {
        for command in [
            "find",
            "find .",
            "find . -name '*.rs'",
            "find -L src -type f -newermt 2024-01-01",
            "find . -name -print0",
            "find . -frob",
            "find -E . -regex '.*rs'",
            "find -O3 -D stat .",
        ] {
            assert_eq!(ok(command), printing(Output::Paths, None), "{command}");
        }
    }

    #[test]
    fn some_primaries_run_commands() {
        for command in [
            "find . -name x -exec rm {} ;",
            "find . -execdir rm {} +",
            "find . -ok rm {} ;",
            "find . -okdir rm {} ;",
            "find . -delete",
            "find . -fprint out",
            "find . -fprint0 out",
            "find . -fprintf out %p",
            "find . -fls out",
        ] {
            let model = ok(command);
            assert!(model.runs_commands, "{command}");
            assert_eq!(model.output, Output::Paths, "{command}");
        }
    }

    #[test]
    fn a_commands_arguments_are_not_primaries() {
        assert_eq!(
            ok("find . -exec echo -print0 ; -name x"),
            Model {
                runs_commands: true,
                ..printing(Output::Paths, None)
            }
        );
        let model = ok("find . -exec echo {} + -print0");
        assert_eq!(model.output, Output::NotRows);
    }

    #[test]
    fn some_primaries_print_no_rows() {
        for command in [
            "find . -print0",
            "find . -printf %p",
            "find . -ls",
            "find --help",
        ] {
            assert_eq!(ok(command).output, Output::NotRows, "{command}");
        }
    }
}
