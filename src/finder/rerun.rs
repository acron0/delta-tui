//! Whether delta tui may run again the command it found writing the rows piped to it: one it
//! knows only reads it runs at once, one it knows can write with the options given it never
//! runs, and any other it runs only when the user says so, or has said so for its program
//! (`rerun-programs`).

use std::path::Path;

/// The programs delta tui knows only read, each with the options that make it write.
const READERS: &[(&str, &[&str])] = &[
    ("rg", &[]),
    ("grep", &[]),
    ("ag", &[]),
    ("ack", &[]),
    ("sift", &[]),
    ("fd", &["-x", "--exec", "-X", "--exec-batch"]),
    (
        "find",
        &[
            "-delete", "-exec", "-execdir", "-ok", "-okdir", "-fprint", "-fprint0", "-fprintf",
            "-fls",
        ],
    ),
];

/// The git subcommands delta tui knows only read.
const GIT_READERS: &[&str] = &["grep", "ls-files"];

/// The program `argv` runs, by its name without its directory.
pub(crate) fn program(argv: &[String]) -> Option<&str> {
    Path::new(argv.first()?).file_stem()?.to_str()
}

/// Whether `argv` only reads, as far as delta tui knows: true for a program it knows reads,
/// without an option that makes it write; false with one; none for any other program.
pub(super) fn reads_only(argv: &[String]) -> Option<bool> {
    let program = program(argv)?;
    if program == "git" {
        let at = crate::calling_process::subcommand_at(argv)?;
        return GIT_READERS.contains(&argv[at].as_str()).then_some(true);
    }
    let (_, writing) = READERS.iter().find(|(name, _)| *name == program)?;
    Some(!argv[1..].iter().any(|arg| writes(arg, writing)))
}

/// Whether `arg` is one of the options `writing`: itself, a long one with `=` and its value, or
/// a short one among others after one `-`.
fn writes(arg: &str, writing: &[&str]) -> bool {
    writing.iter().any(|option| {
        arg == *option
            || (option.starts_with("--") && arg.starts_with(&format!("{option}=")))
            || (option.len() == 2
                && !option.starts_with("--")
                && arg.starts_with('-')
                && !arg.starts_with("--")
                && arg[1..].contains(&option[1..]))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn known_readers_only_read_unless_with_an_option_that_writes() {
        for line in [
            "rg -n foo",
            "/opt/homebrew/bin/fd -H foo",
            "find . -name *.rs",
            "git ls-files",
            "git -C sub grep -n foo",
        ] {
            assert_eq!(reads_only(&argv(line)), Some(true), "{line}");
        }
        for line in [
            "find . -name x -delete",
            "find . -exec rm {} ;",
            "fd foo -x rm",
            "fd -Hx rm",
            "fd --exec=rm foo",
        ] {
            assert_eq!(reads_only(&argv(line)), Some(false), "{line}");
        }
    }

    #[test]
    fn other_programs_and_git_subcommands_are_not_known() {
        for line in ["sort -u", "cat list.txt", "git log", "git"] {
            assert_eq!(reads_only(&argv(line)), None, "{line}");
        }
    }
}
