use std::{ffi::OsString, path::PathBuf};

use clap::{FromArgMatches, Parser, Subcommand, error::ErrorKind};

#[derive(Default, Debug, Parser)]
#[command(name = "gitu")]
#[command(flatten_help = true)]
pub struct Args {
    /// The directory delta tui was started in, where a search command given to it runs: the
    /// current directory if not given. Not a command-line option.
    #[arg(skip)]
    pub dir: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Option<Commands>,

    /// Open a file directly in the file view.
    pub file: Option<PathBuf>,

    /// A command whose output lines search opens over: `delta tui -- <command>`.
    #[arg(last = true)]
    pub search: Vec<String>,

    /// Open the finder app with this name, such as files or search, alone: closing it quits.
    #[clap(long, conflicts_with_all = ["file", "search"])]
    pub app: Option<String>,

    /// Jump to this 1-based line number when opening a file directly in the file view.
    #[clap(long)]
    pub line: Option<u32>,

    /// Project root directory for workspace threads when opening a file outside a git repository.
    #[clap(long)]
    pub root: Option<PathBuf>,

    /// Send keys on startup (eg: `delta tui -k ll`).
    ///     It is possible to send:
    ///     - single char-keys: a, b, c, ...
    ///     - special keys: <backspace>, <enter>, <up>, <tab>, <delete>, <esc>, ...
    ///     - modifiers: <ctrl+a>, <ctrl+shift+alt+a>, <shift+delete>
    #[clap(short, long, verbatim_doc_comment)]
    pub keys: Option<String>,

    /// Print one frame and exit. Useful for debugging.
    #[clap(long, action)]
    pub print: bool,

    /// Paging a patch piped to delta tui, as git's pager, print it and exit if it
    /// fits on one screen, as less's --quit-if-one-screen.
    #[clap(long, action)]
    pub quit_if_one_screen: bool,

    /// Enable logging to 'delta-tui.log'
    #[clap(long, action)]
    pub log: bool,

    /// Show external command output in the message area.
    #[clap(long, action)]
    pub debug: bool,

    #[clap(long, action)]
    /// Print version
    pub version: bool,

    /// Print instructions for an AI agent on using delta to review code with a person, as a
    /// skill: markdown with YAML front matter, which can be saved as a SKILL.md.
    #[clap(long, action)]
    pub agent_instructions: bool,

    /// Print a diagram of the states a PR's reviews go through, locally and on GitHub, in the
    /// format given: d2, to be laid out by d2's TALA engine.
    #[clap(long, value_enum, value_name = "FORMAT")]
    pub pr_state_machine_diagram: Option<DiagramFormat>,

    /// Print every setting the TUI takes from git config's [delta] section, with what it does
    /// and its value here, as git config (the default), or as JSON with `--show-config=json`.
    #[clap(
        long,
        value_enum,
        value_name = "FORMAT",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "text"
    )]
    pub show_config: Option<ConfigFormat>,

    /// Config file to use
    #[clap(short, long)]
    pub config: Option<PathBuf>,

    /// Print the settings in git config's old [delta-tui] sections as they go in [delta], and
    /// exit. This option is temporary and will be removed.
    #[clap(long, action)]
    pub migrate_old_config: bool,
}

/// `args` parsed by `command`, which is [`Args::command`](clap::CommandFactory::command), changed
/// as the caller likes, with `-h` and `--help` listing the settings the TUI takes from git config
/// after the options. Making the list takes milliseconds, so it is made only when help is printed.
pub fn try_parse_with(
    command: clap::Command,
    args: impl IntoIterator<Item = impl Into<OsString> + Clone>,
) -> Result<Args, clap::Error> {
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    // Parsing builds a command, and a built command has decided whether `--help` says more than
    // `-h`, so the list is added to a copy not yet built.
    match command.clone().try_get_matches_from(&args) {
        Ok(matches) => Args::from_arg_matches(&matches).map(|mut parsed| {
            if let Some(command) = &mut parsed.command {
                command.keep_leading_dashes(&args);
            }
            parsed
        }),
        Err(error) if error.kind() == ErrorKind::DisplayHelp => Err(command
            .after_help(crate::show_config::short_help())
            .after_long_help(crate::show_config::long_help())
            .try_get_matches_from(args)
            .expect_err("help is asked for")),
        Err(error) => Err(error),
    }
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    Show {
        reference: String,
    },
    /// Interactively rebase onto <upstream>, editing the instruction list in delta tui.
    Rebase {
        upstream: String,
    },
    /// Edit a `git rebase -i` instruction list, for use as GIT_SEQUENCE_EDITOR:
    ///     GIT_SEQUENCE_EDITOR='delta tui sequence-editor' git rebase -i <upstream>
    #[clap(verbatim_doc_comment)]
    SequenceEditor {
        file: PathBuf,
    },
    Blame {
        file: String,
        #[clap(short, long)]
        rev: Option<String>,
    },
    /// Read and write line-anchored comment threads on workspace files or a PR, for scripts and
    /// agents. Pass --workspace or --root <dir> to target workspace files, or --head/--base (or
    /// neither, inside a git repo) to target the current branch's PR.
    Threads {
        #[command(subcommand)]
        command: ThreadsCommand,
    },
    /// Review operations (checkpoints, walkthroughs, and syncing with a GitHub PR).
    Review {
        #[command(subcommand)]
        command: ReviewCommand,
    },
    /// Search with rg: `delta tui rg <pattern>` opens search with this command.
    #[command(disable_help_flag = true)]
    Rg {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Search with git grep: `delta tui git grep <pattern>` opens search with this command.
    #[command(disable_help_flag = true)]
    Git {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Search with grep: `delta tui grep -rn <pattern> .` opens search with this command.
    #[command(disable_help_flag = true)]
    Grep {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Print the lines of stdin that a finder's filter keeps, in the order a finder lists them.
    /// Terms match as fzf's do: fuzzily, or exactly with `'term`, at the start with `^term`, at
    /// the end with `term$`, and `!term` keeps lines without the term. Search results match by
    /// their path. `Δ` in a finder's command line is this command.
    Filter {
        /// Match each term exactly, and `'term` fuzzily, as `fzf --exact` does.
        #[arg(long)]
        exact: bool,
        /// The terms, joined by spaces: `\ ` is a space within a term.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        terms: Vec<String>,
    },
    /// Find files with fd: `delta tui fd <pattern>` opens search with this command.
    #[command(disable_help_flag = true)]
    Fd {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

impl Args {
    /// The command line search runs, given after `--` or as a search subcommand, or what is
    /// wrong with it.
    pub(crate) fn search_command(&self) -> Option<Result<String, String>> {
        if !self.search.is_empty() {
            return Some(Ok(crate::finder::line::join(&self.search)));
        }
        self.command.as_ref().and_then(Commands::search_command)
    }

    /// The search command given, as `delta tui rg …`, `delta tui -- <command>` and the like, to run
    /// as it is, as if delta tui were not there: when stdin or stdout is not a terminal, so that
    /// it reads, writes and exits as it would; when delta tui knows it prints something other
    /// than paths or search results, such as its help or counts; and when delta tui can't be sure
    /// it only reads (see [`crate::commands::check`]), as a finder runs only commands it knows
    /// only read. So an alias such as `rg='delta tui rg'` changes only what rg does in a terminal
    /// when it lists rows.
    pub fn runs_itself(
        &self,
        stdin_is_terminal: bool,
        stdout_is_terminal: bool,
    ) -> Option<Vec<String>> {
        let argv = match self.command.as_ref() {
            _ if !self.search.is_empty() => self.search.clone(),
            // A command delta tui refuses, as `git log`, is not run.
            Some(command) if command.search_command()?.is_ok() => command.argv()?,
            _ => return None,
        };
        let lists_rows = || {
            crate::commands::check(&argv)
                .is_ok_and(|checked| checked.model.output != crate::commands::Output::NotRows)
        };
        (!stdin_is_terminal || !stdout_is_terminal || !lists_rows()).then_some(argv)
    }

    /// Whether delta tui opens a finder: over a search command, or a finder app.
    pub(crate) fn opens_finder(&self) -> bool {
        self.search_command().is_some() || self.app.is_some()
    }
}

impl Commands {
    /// Put back the `--` that clap drops when it comes first among a search subcommand's
    /// arguments, as in `delta tui rg -- -c`, where it says that `-c` is the pattern: `args`,
    /// the command line parsed, ends with the subcommand's name, `--`, then its arguments.
    fn keep_leading_dashes(&mut self, args: &[OsString]) {
        let (Commands::Rg { args: kept }
        | Commands::Git { args: kept }
        | Commands::Grep { args: kept }
        | Commands::Fd { args: kept }) = self
        else {
            return;
        };
        let dropped = args.len() > kept.len()
            && args[args.len() - kept.len() - 1] == "--"
            && args[args.len() - kept.len()..]
                .iter()
                .zip(kept.iter())
                .all(|(arg, kept)| arg == kept.as_str());
        if dropped {
            kept.insert(0, "--".to_owned());
        }
    }

    /// The command line of a search subcommand, `rg …`, `git …`, `grep …` or `fd …`.
    fn argv(&self) -> Option<Vec<String>> {
        let (program, args) = match self {
            Commands::Rg { args } => ("rg", args),
            Commands::Git { args } => ("git", args),
            Commands::Grep { args } => ("grep", args),
            Commands::Fd { args } => ("fd", args),
            _ => return None,
        };
        Some(
            std::iter::once(program.to_owned())
                .chain(args.iter().cloned())
                .collect(),
        )
    }

    /// The command line search runs, if this is a command search runs, or what is wrong with it.
    pub(crate) fn search_command(&self) -> Option<Result<String, String>> {
        let argv = self.argv()?;
        if argv[0] == "git" && argv.get(1).map(String::as_str) != Some("grep") {
            return Some(Err(
                "delta tui git runs only git grep: run delta tui git grep <pattern>".to_owned(),
            ));
        }
        Some(Ok(crate::finder::line::join(argv)))
    }
}

/// The side of a PR's diff a line is on: the new file's, or the old file's, for a removed line.
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum ReviewSide {
    New,
    Old,
}

/// The formats `--show-config` can print.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum ConfigFormat {
    Text,
    Json,
}

/// The formats `--pr-state-machine-diagram` can print.
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum DiagramFormat {
    D2,
}

#[derive(Debug, Subcommand)]
pub enum ThreadsCommand {
    /// Edit a comment, with its new text read from stdin: a local comment, or your own comment in
    /// a review on GitHub, which is edited there and fetched again.
    Edit {
        /// The comment's id, as `delta tui threads show` prints it.
        comment: String,
        /// Change it although it is in a submitted review on GitHub, which others see.
        #[clap(long)]
        publish: bool,
        /// Target the current git worktree's workspace threads.
        #[clap(long, conflicts_with_all = ["root", "head", "base"])]
        workspace: bool,
        /// Target workspace threads for the given project root directory (works outside git).
        #[clap(long, conflicts_with_all = ["head", "base"])]
        root: Option<PathBuf>,
        #[clap(long)]
        head: Option<String>,
        #[clap(long)]
        base: Option<String>,
    },
    /// Delete a local comment, or your own reply in a review on GitHub. A thread's first comment
    /// can't be deleted while the thread has replies.
    Delete {
        /// The comment's id, as `delta tui threads show` prints it.
        comment: String,
        /// Delete it although it is in a submitted review on GitHub, which others see.
        #[clap(long)]
        publish: bool,
        /// Target the current git worktree's workspace threads.
        #[clap(long, conflicts_with_all = ["root", "head", "base"])]
        workspace: bool,
        /// Target workspace threads for the given project root directory (works outside git).
        #[clap(long, conflicts_with_all = ["head", "base"])]
        root: Option<PathBuf>,
        #[clap(long)]
        head: Option<String>,
        #[clap(long)]
        base: Option<String>,
    },
    /// Print threads as markdown: each thread's file and line, the lines it is on, and its
    /// comments, with their ids.
    Show {
        /// Print workspace threads as JSON: each thread's id, file, the line it is on now (`null`
        /// once it has gone), what an agent is doing about it (`agent`: a message `waiting` for an
        /// agent, or an agent `working` on one, with when it was `active` last and its
        /// `progress`), and comments, with whether each is an agent's progress. The format may
        /// change between versions.
        #[clap(long)]
        json: bool,
        /// Target the current git worktree's workspace threads.
        #[clap(long, conflicts_with_all = ["root", "head", "base"])]
        workspace: bool,
        /// Target workspace threads for the given project root directory (works outside git).
        #[clap(long, conflicts_with_all = ["head", "base"])]
        root: Option<PathBuf>,
        #[clap(long)]
        head: Option<String>,
        #[clap(long)]
        base: Option<String>,
    },
    /// Comment on a line, a file, or the whole review/workspace, with the comment read from stdin.
    Comment {
        /// The file's path, relative to the project root / repository root. Omit to create a
        /// whole-review (or whole-workspace) local-only thread.
        #[clap(long)]
        path: Option<String>,
        /// Comment on the PR's GitHub description instead of a file (always local-only).
        #[clap(long, conflicts_with_all = ["path", "commit", "workspace", "root"])]
        pr_body: bool,
        /// Comment on a commit (by OID or git revision; always local-only in workspace threads).
        #[clap(long, conflicts_with_all = ["path", "pr_body", "line", "head", "base", "draft"])]
        commit: Option<String>,
        /// The line number (1-based). Omit to create a file-scoped (or whole-description) thread.
        #[clap(long)]
        line: Option<u32>,
        #[clap(long, value_enum, default_value_t = ReviewSide::New)]
        side: ReviewSide,
        /// The name of the agent writing the comment, shown with it.
        #[clap(long)]
        agent: Option<String>,
        /// Where the agent runs, such as its tmux pane, for `{agent-session}`.
        #[clap(long, requires = "agent")]
        agent_session: Option<String>,
        /// Make the comment local-only: sync never posts it to GitHub.
        #[clap(long, conflicts_with = "draft")]
        local: bool,
        /// Put the comment in your PR draft review, which sync posts to GitHub.
        #[clap(long)]
        draft: bool,
        /// Then send an agent a message asking it to respond to the thread, as saving a comment
        /// with a message does in delta tui. The comment is local-only unless `--draft` is given.
        /// The message waits for `threads listen`: `send-message-command` is not run.
        #[clap(long)]
        message: bool,
        /// Target the current git worktree's workspace threads.
        #[clap(long, conflicts_with_all = ["root", "head", "base"])]
        workspace: bool,
        /// Target workspace threads for the given project root directory (works outside git).
        #[clap(long, conflicts_with_all = ["head", "base"])]
        root: Option<PathBuf>,
        #[clap(long)]
        head: Option<String>,
        #[clap(long)]
        base: Option<String>,
    },
    /// Import threads as JSON from stdin into workspace threads (default) or a PR (when
    /// --head/--base is given). Re-importing with the same ids updates without duplicating.
    Import {
        /// Default file path (relative to the project root) for threads that omit `path`.
        #[clap(long)]
        path: Option<String>,
        /// Target the current git worktree's workspace threads.
        #[clap(long, conflicts_with_all = ["root", "head", "base"])]
        workspace: bool,
        /// Target workspace threads for the given project root directory (works outside git).
        #[clap(long, conflicts_with_all = ["head", "base"])]
        root: Option<PathBuf>,
        #[clap(long)]
        head: Option<String>,
        #[clap(long)]
        base: Option<String>,
    },
    /// Reply to a thread, with the reply read from stdin.
    Reply {
        /// The thread's id, as `delta tui threads show` prints it. With none, the reply answers
        /// the latest message about the whole PR or workspace, and shows in the bottom bar.
        thread: Option<String>,
        /// The name of the agent writing the reply, shown with it.
        #[clap(long)]
        agent: Option<String>,
        /// Where the agent runs, such as its tmux pane, for `{agent-session}`.
        #[clap(long, requires = "agent")]
        agent_session: Option<String>,
        /// Make the reply local-only: sync never posts it to GitHub.
        #[clap(long, conflicts_with = "draft")]
        local: bool,
        /// Put the reply in your PR draft review, which sync posts to GitHub.
        #[clap(long)]
        draft: bool,
        /// Then send an agent a message asking it to respond to the thread, as saving a reply
        /// with a message does in delta tui. The reply is local-only unless `--draft` is given.
        /// The message waits for `threads listen`: `send-message-command` is not run.
        #[clap(long)]
        message: bool,
        /// Target the current git worktree's workspace threads.
        #[clap(long, conflicts_with_all = ["root", "head", "base"])]
        workspace: bool,
        /// Target workspace threads for the given project root directory (works outside git).
        #[clap(long, conflicts_with_all = ["head", "base"])]
        root: Option<PathBuf>,
        #[clap(long)]
        head: Option<String>,
        #[clap(long)]
        base: Option<String>,
    },
    /// Show an agent's progress, read from stdin: on a thread as its unfinished comment there, or,
    /// with no thread, on a message about the whole PR or workspace in the bottom bar. Each
    /// progress replaces the last, and the agent's reply replaces it.
    Progress {
        /// The thread's id, as `delta tui threads show` prints it.
        thread: Option<String>,
        /// Clear the progress on a message about the whole PR or workspace from the bottom bar.
        #[clap(long, conflicts_with = "thread")]
        done: bool,
        /// The name of the agent writing the progress, shown with it.
        #[clap(long)]
        agent: Option<String>,
        /// Where the agent runs, such as its tmux pane, for `{agent-session}`.
        #[clap(long, requires = "agent")]
        agent_session: Option<String>,
        /// Target the current git worktree's workspace threads.
        #[clap(long, conflicts_with_all = ["root", "head", "base"])]
        workspace: bool,
        /// Target workspace threads for the given project root directory (works outside git).
        #[clap(long, conflicts_with_all = ["head", "base"])]
        root: Option<PathBuf>,
        #[clap(long)]
        head: Option<String>,
        #[clap(long)]
        base: Option<String>,
    },
    /// Wait for messages to agents, which the person sends in delta tui with `@`, print them, and
    /// exit. Each message is printed once, by the first listen after it is sent.
    Listen {
        /// The name of the agent listening, shown in the PR summary while it waits.
        #[clap(long)]
        agent: Option<String>,
        /// Where the agent runs, such as its tmux pane.
        #[clap(long, requires = "agent")]
        agent_session: Option<String>,
        /// Listen only to the current git worktree's workspace threads.
        #[clap(long, conflicts_with_all = ["root", "head", "base"])]
        workspace: bool,
        /// Listen only to workspace threads for the given project root directory (works outside git).
        #[clap(long, conflicts_with_all = ["head", "base"])]
        root: Option<PathBuf>,
        #[clap(long)]
        head: Option<String>,
        #[clap(long)]
        base: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum ReviewCommand {
    /// Copy the reviews of the branch's GitHub PR, as you see them, into the local PR, replacing
    /// the copy fetched before. Local comments, draft or local-only, are not changed.
    Fetch {
        #[clap(long)]
        head: Option<String>,
        #[clap(long)]
        base: Option<String>,
    },
    /// Sync reviews with GitHub: copy GitHub's reviews into the local PR, and add every draft
    /// comment to your pending review there. With no draft comments, it only copies GitHub's
    /// reviews. Local-only comments are never posted. It never pushes or pulls: the branch must be
    /// where GitHub has it, and otherwise it says which command makes them agree.
    Sync {
        /// Create a draft PR on GitHub if the branch has none. A PR makes the branch visible to
        /// everyone who can see the repository.
        #[clap(long)]
        create_pr: bool,
        #[clap(long)]
        head: Option<String>,
        #[clap(long)]
        base: Option<String>,
    },
    /// Move a local comment to local-only, which sync never posts, or to your draft review, which
    /// sync posts to GitHub.
    Move {
        /// The comment's id, as `delta tui threads show` prints it.
        comment: String,
        /// Move it to local-only.
        #[clap(long, conflicts_with = "draft", required_unless_present = "draft")]
        local: bool,
        /// Move it to your draft review, which is started if you have none.
        #[clap(long)]
        draft: bool,
        #[clap(long)]
        head: Option<String>,
        #[clap(long)]
        base: Option<String>,
    },
    /// Manage guided walkthrough chapters on the review.
    Walkthrough {
        #[clap(subcommand)]
        command: WalkthroughCommand,
    },
    /// Report live progress on the review (e.g. while writing a review or walkthrough), or clear
    /// it with --done. Reads stdin when no message is given.
    Progress {
        /// Progress text; reads stdin when omitted.
        #[clap(conflicts_with = "done")]
        message: Option<String>,
        /// Mark the active progress done and clear the status bar.
        #[clap(long)]
        done: bool,
        /// The name of the agent reporting progress.
        #[clap(long)]
        agent: Option<String>,
        #[clap(long)]
        head: Option<String>,
        #[clap(long)]
        base: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum WalkthroughCommand {
    /// Validate a walkthrough JSON manifest (from stdin or --file) and attach it as a chapter.
    /// Every +/- line in the commit range must be covered exactly once.
    Set {
        /// Cover changes since this revision (`<rev>..HEAD`).
        #[clap(long)]
        from: Option<String>,
        /// Read the manifest JSON from this file instead of stdin.
        #[clap(long)]
        file: Option<String>,
        /// Overwrite an existing chapter for the exact same commit range (preserving its id and comments).
        #[clap(long)]
        replace: bool,
        /// The name of the agent that wrote this walkthrough.
        #[clap(long)]
        agent: Option<String>,
        #[clap(long)]
        head: Option<String>,
        #[clap(long)]
        base: Option<String>,
    },
    /// Print the PR's walkthrough chapters.
    Show {
        #[clap(long)]
        head: Option<String>,
        #[clap(long)]
        base: Option<String>,
    },
    /// Remove all walkthrough chapters, or one chapter by --id.
    Clear {
        /// Remove only the chapter with this id.
        #[clap(long)]
        id: Option<String>,
        #[clap(long)]
        head: Option<String>,
        #[clap(long)]
        base: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::Args;
    use clap::{CommandFactory, Parser};

    /// What `delta tui <args>` runs itself, as if delta tui were not there, given whether stdin
    /// and stdout are terminals.
    fn runs_itself(args: &[&str], stdin: bool, stdout: bool) -> Option<Vec<String>> {
        let args = crate::cli::try_parse_with(
            Args::command(),
            std::iter::once("gitu").chain(args.iter().copied()),
        )
        .unwrap();
        args.runs_itself(stdin, stdout)
    }

    fn argv(words: &[&str]) -> Option<Vec<String>> {
        Some(words.iter().map(|word| (*word).to_owned()).collect())
    }

    /// A search command whose output is redirected, or whose input is piped, runs as it would
    /// without delta tui: an alias such as `rg='delta tui rg'` changes only what is drawn in a
    /// terminal.
    #[test]
    fn a_search_command_not_in_a_terminal_runs_itself() {
        for (stdin, stdout) in [(true, false), (false, true), (false, false)] {
            assert_eq!(
                runs_itself(&["rg", "-n", "x"], stdin, stdout),
                argv(&["rg", "-n", "x"])
            );
            assert_eq!(runs_itself(&["fd", "x"], stdin, stdout), argv(&["fd", "x"]));
            assert_eq!(
                runs_itself(&["grep", "-rn", "x", "."], stdin, stdout),
                argv(&["grep", "-rn", "x", "."])
            );
            assert_eq!(
                runs_itself(&["git", "grep", "x"], stdin, stdout),
                argv(&["git", "grep", "x"])
            );
            assert_eq!(
                runs_itself(&["--", "ls", "-l"], stdin, stdout),
                argv(&["ls", "-l"])
            );
        }
        assert_eq!(runs_itself(&["rg", "x"], true, true), None);
        assert_eq!(runs_itself(&["--", "ls"], true, true), None);
        // A `--` among the arguments, first or later, is kept.
        assert_eq!(
            runs_itself(&["rg", "--", "-c"], false, false),
            argv(&["rg", "--", "-c"])
        );
        assert_eq!(
            runs_itself(&["rg", "-n", "--", "-c"], false, false),
            argv(&["rg", "-n", "--", "-c"])
        );
    }

    /// In a terminal, a command that prints something other than rows, such as its help, or
    /// that delta tui can't be sure only reads, runs as it is, as a finder runs only commands it
    /// knows only read: an alias such as `fd='delta tui fd'` still gives fd's help, and
    /// `fd -x` runs.
    #[test]
    fn a_command_that_prints_no_rows_or_may_do_more_than_read_runs_itself() {
        for args in [
            &["rg", "--help"][..],
            &["rg", "-c", "x"],
            &["fd", "-x", "rm"],
            &["rg", "--no-such-option", "x"],
            &["--", "sh", "-c", "echo x"],
            &["--", "touch", "x"],
        ] {
            let command = args.strip_prefix(&["--"][..]).unwrap_or(args);
            assert_eq!(runs_itself(args, true, true), argv(command), "{args:?}");
        }
        assert_eq!(runs_itself(&["rg", "-i", "x"], true, true), None);
    }

    /// `--log` writes to `delta-tui.log`, and `--help` says so.
    #[test]
    fn the_log_is_delta_tui_log() {
        assert_eq!(crate::LOG_FILE_NAME, "delta-tui.log");
        let help = Args::try_parse_from(["gitu", "--help"])
            .unwrap_err()
            .to_string();
        assert!(help.contains("'delta-tui.log'"), "{help}");
    }

    /// The help, with the list of settings, calls the program `delta tui`, not gitu. It may
    /// still name the environment variables and the config file that keep gitu's names.
    #[test]
    fn the_help_says_delta_tui_not_gitu() {
        let command = || Args::command().name("delta tui").bin_name("delta tui");
        for args in [
            &["delta tui", "--help"][..],
            &["delta tui", "-h"],
            &["delta tui", "rebase", "--help"],
        ] {
            let help = super::try_parse_with(command(), args)
                .unwrap_err()
                .to_string();
            let without_kept_names = help
                .replace("GITU_", "")
                .replace("~/.config/gitu/config.toml", "");
            let mentions: Vec<&str> = without_kept_names
                .lines()
                .filter(|line| line.to_lowercase().contains("gitu"))
                .collect();
            assert!(mentions.is_empty(), "{args:?}:\n{}", mentions.join("\n"));
        }
    }
}
