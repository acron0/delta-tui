# delta tui: instructions for agents

`delta tui` is a git interface in the terminal, built from a fork of gitu and embedded in delta, with delta as its renderer. It is the structured pager git launches in place of `less`, and delta renders every diff inside it. It is also a file/code review tool: line-anchored comment threads on workspace files (inside or outside a git repository), on commits, and on local branch reviews, written by the user or by an agent, synced with GitHub PR reviews.

## Where things are

| repo | where | what |
|---|---|---|
| gitu fork, [dandavison/delta-tui](https://github.com/dandavison/delta-tui) | `main` in `~/src/delta-tui` | where the work happens; published as the crate `delta-tui`. |
| delta | `main` in `~/src/delta` | `delta tui` ([`src/subcommands/gitu.rs`](https://github.com/dandavison/delta/blob/main/src/subcommands/gitu.rs)), depending on the published `delta-tui`, behind the default-on cargo feature `gitu`. |

`delta tui` parses its arguments and calls `delta_tui::run`, making the running delta binary the renderer. Its settings are keys in git config's `[delta]` section and in delta features ([`src/config_git.rs`](src/config_git.rs)); `delta tui --show-config` lists them with their values.

## Building and releasing

After each finished commit, run `delta-build` in this worktree. It builds `~/src/delta` with this worktree's `delta-tui` and points `~/bin/delta` at it.

Releasing: `make bump-version` (bumps, builds, commits); `make publish` (GitHub workflow: CI, then publishes `main` to crates.io); then in delta, `make bump-tui`. Never push or publish without the owner's say-so.

## Tests

```sh
cargo test                                    # about 65s
cargo test -- tests::local_pr:: tests::pr::   # a module
cargo test -- --exact tests::pr::i_on_a_thread_opens_a_reply_box_after_it
make test                                     # what CI runs on Linux
```

While working, run only the tests near the change, with `cargo fmt` and `cargo clippy --all-targets`. Leave full runs to GitHub CI ([`.github/workflows/ci.yml`](.github/workflows/ci.yml); by hand: `gh workflow run ci.yml --ref <branch>`). On Linux CI runs `make test` under `xvfb-run` (for a clipboard): `scripts/check-append-only` (needs full history), snapshots with `--unreferenced reject`, a bench build, clippy with warnings denied, fmt. On macOS and Windows it runs `cargo test`.

- **The renderer.** Tests render through `annotating_renderer` ([`src/tests/pager.rs`](src/tests/pager.rs)), an awk script imitating delta with plain styles: delta's file headers and OSC 1717 records. `GITU_TEST_RENDERER=delta cargo test` uses the `delta` on `PATH` instead. The script does not copy delta's merge-conflict boxes or its second header after a mode-only change ([delta#2288](https://github.com/dandavison/delta/issues/2288)), and copies delta's header labels, so it drifts when delta changes them.
- **Repositories.** Each test gets a bare remote and a clone, copied from a template made once per run ([`src/tests/helpers/repo.rs`](src/tests/helpers/repo.rs)). Every repository starts at commit `b66a0bf`. `DELTA_THREADS_DIR` points at a per-process temp directory.
- **Environment.** git's dates, names and global config are fixed; `GITU_SHOW_EDITOR=true`. Streaming is off (`RenderParams::streaming`) except in the streaming tests.
- **The terminal.** `TestBuffer` ([`src/term.rs`](src/term.rs)) records each frame, and shows what the TUI is busy with in place of the spinner until the TUI next draws.
- **GitHub.** Tests never reach the real `gh`: apps get `NoGitHub` ([`src/tests/helpers/github.rs`](src/tests/helpers/github.rs)); review tests use `FakeGitHub` ([`src/tests/pr.rs`](src/tests/pr.rs)), which can hold its answers and panics if asked on the main thread. Tests against real GitHub ([`src/tests/real_github.rs`](src/tests/real_github.rs), `cargo test-github`) push branches and create PRs in the private repository `dandavison/delta-test`: run them only when asked.
- **Snapshots** are insta's. A style change changes only a snapshot's `styles_hash`.
- **difftastic** tests need `difft` on `PATH`; skipped without it unless `GITU_REQUIRE_DIFFTASTIC=1` (CI sets it). `make record-difftastic-fixtures` records their fixtures.
- **The review lifecycle.** [`src/tests/lifecycle.rs`](src/tests/lifecycle.rs) runs random sequences of the state machine's actions through the CLI and a multi-user fake GitHub, checking delta tui against the model after each (`GITU_LIFECYCLE_SEQUENCES`, `_STEPS`, `_SEED`). Exhaustive check up to 7 actions: `cargo test --release -- pr::lifecycle --ignored`.

Flaky under load, pass alone: `term::tests::a_terminal_has_hung_up_once_its_other_end_is_closed`, `pager::a_diffstat_is_drawn_before_the_renderer_reaches_its_files`, `pager::files_starting_folded_fill_the_first_screen`, `show::the_commit_view_is_drawn_before_the_renderer_finishes`, `local_pr::an_agents_reply_shows_without_refreshing`.

Never replay keys (`delta tui -k …`) in the owner's repositories: keys that miss what is on screen run git commands bound to them.

## How the TUI works

- **Rows carry patch identity.** delta writes OSC 1717 records (file, hunk, line; `C` for commits is delta's own) on each row ([the spec](https://github.com/stefanhaller/diff-line-metadata-spec)). delta tui parses the patch itself and maps rows to patch lines through the records, so any layout can be navigated, folded and staged. Rows without records are not navigable; in side-by-side the right column starts at its record's column.
- **Every patch and log view is the pager** ([`src/screen/pager.rs`](src/screen/pager.rs)) on a live git command. Commands delta tui builds take `log-args`/`show-args`; typed ones take git's config. A commit is a cursor stop only where `commit-regex` matches; a log with none opens with an error saying to set `delta.commit-regex`.
- **delta tui re-runs git's command.** git does not tell its pager what it ran, so delta tui finds the git process ([`src/calling_process.rs`](src/calling_process.rs)) and runs the command itself, without reading what git piped. The command decides the ops offered (stage, unstage, apply, reverse) and is re-run on every refresh, so only read-only subcommands are accepted. A bare `git status` opens the status screen. With no subcommand and stdin not a terminal, delta tui pages stdin, also outside git (`pages` in [`src/lib.rs`](src/lib.rs)).
- **Streaming** ([`src/stream.rs`](src/stream.rs)) is the likeliest source of bugs. The first screen is built from a partial snapshot cut back to whole hunks (so staging from it is safe), once there are two screenfuls or after 500ms, then rebuilt when the rest arrives (`Screen::finish`, `Screen::take_items` in `src/screen/mod.rs`). Files start folded to their diffstat rows (`start-folded`); a file keeps the user's fold across rebuilds by its paths (`file_id` in `src/items.rs`).
- **`right` goes in, `left` comes out.** `left` folds what the user unfolded on this screen, else pops the screen; it never quits, and stops at a PR's screen.
- **A renderer that fails** does not stop the view: delta tui draws what it can under an error row (`diff_renderer::failure_message`, `items::error_row`).
- **Features and themes.** delta tui passes delta features as `DELTA_FEATURES=+…` (`-name` turns one off), an overlay on the user's config. `[delta]` settings win over every feature, so TUI styles and themeable settings belong in `[delta "<feature>"]` sections. Comments have light and dark default themes, chosen by delta's light/dark mode; an agent's comments after the user's last one in a thread use `comment-unanswered-style`.
- **Shell commands and views** run from a feature key, with `{commit}`, `{file}`, `{line}`, `{branch}`, `{command}`, `{input}` and `{agent-session}` filled in ([`src/ops/command.rs`](src/ops/command.rs)), under `sh -c` in the repository root with the TUI's `COLUMNS` and `DELTA_FEATURES`. On a comment, `{file}` and `{line}` are its thread's.
- **The file view** (`.`, or `delta tui <file> [--line <n>]`) renders a file with `cat-command` (`delta cat`), or markdown with delta's in-process renderer. With `inline-images = sixel`, an image linked alone on its line is drawn as sixel below it ([`src/inline_image.rs`](src/inline_image.rs)); `I` on a markdown code block draws the image `image-command` makes from it. Comments draw images too: one linked alone on its line (path relative to the project root), and after `I`, their code blocks (`inline_image::parts`). Images are redrawn after the text each frame, never on the last row (a sixel there scrolls the terminal). `--log` logs frame and key timings.
- **Busy.** An action over 200ms shows a spinner from its own thread; a question the action asks pauses it (`App::asking` in [`src/app.rs`](src/app.rs)).
- **Text entry.** Prompts and pickers share [`src/text_input.rs`](src/text_input.rs); the comment box is [`src/text_area.rs`](src/text_area.rs).

The owner's config, `~/src/devenv/dotfiles/delta/delta.gitconfig`, shows how settings, bindings, commands and views compose through features.

## Threads and code review

### The model

- **Threads** ([`src/threads/`](src/threads)) are the base abstraction: line, file (`Subject::File`), whole-review/workspace (`Subject::Review`) and commit (`Subject::Commit`) threads, stored in SQLite. Line threads follow their lines by the text and context their anchor records (`CONTEXT = 3`); editing the anchored line keeps the thread with an "anchor changed" note; deleting it marks the thread outdated. `OpenThreads` holds the UI state shared by workspace views and reviews, with `pr: Option<PrState>`.
- **Workspace threads** ([`src/threads/workspace.rs`](src/threads/workspace.rs)) are per project root (git worktree root, or `--root <dir>` / the file's directory outside git), local-only, read against the working tree. A worktree's are keyed by git's worktree id, so they survive `git worktree move`, and are not shared with other worktrees. They back the file view, uncommitted diffs and the status screen. Commit threads are workspace threads.
- **Review**: a branch and its base, shared by all the repository's worktrees ([`src/pr/local.rs`](src/pr/local.rs)). The UI says **Review** for the local concept and **PR** only for GitHub. Base: `--base`, else the GitHub PR's base, else the default branch of the repository `gh` targets. The `github_*` tables cache what GitHub last said, so a review opened before draws without asking GitHub; any migration may empty them. Agents use the CLI, never the database.
- **Storage** ([`src/threads/db.rs`](src/threads/db.rs)): `<git common dir>/delta/delta.sqlite3` for a repository; `$XDG_DATA_HOME/delta/delta.sqlite3` (`DELTA_THREADS_DIR` overrides the directory) outside git.
  - A new database is built beside its path (migrated, WAL) and hard-linked into place, taking in pre-SQLite JSON thread files. Reading creates no database unless there are JSON files to take in.
  - Migration happens on open, after a backup, in one `BEGIN IMMEDIATE` transaction on `user_version`; a database from a newer delta is refused. Each write is one `BEGIN IMMEDIATE` load-change-store.
  - Other processes' commits are noticed via `PRAGMA data_version` on a kept connection (TUI: each main-loop update; `threads listen`: every 250ms).
  - **The database is the only data kept compatible across versions**: every later delta must open any earlier one's database and read unchanged what users wrote. CLI output is markdown, except `threads show --json`, whose format is the `Shown` types in `workspace.rs`, read by the owner's `~/src/threads` tool: add only what a program needs, never expose internals. Enforced by failing checks:
    - A schema change is a new `src/threads/migrations/<N>.sql` in `MIGRATIONS`. Committed migrations and fixtures are never edited, renamed or removed (`scripts/check-append-only`); fix an unmerged mistake by folding into the commit that added it.
    - [`src/threads/schema.sql`](src/threads/schema.sql) is generated by `make db-schema`; read the schema there.
    - Each version has a fixture `src/tests/fixtures/schema/v<N>.sql` with rows in every table, and a query `src/tests/fixtures/user-data/v<N>.sql` selecting what users wrote; a test migrates each and checks delta reads it all.
    - The database paths never change.
- **Author:** git's `user.name` (or `$USER`). An agent writes as the author; `--agent <name>` labels its comments, and sync prefixes them `[agent]` on GitHub.
- **Reviews on a GitHub PR:** a local `draft`, or a copy of one on GitHub (`pending`, `submitted`, `dismissed`). A comment in no review is local-only and never posted; whole-review threads, PR-description threads (`--pr-body`) and agent conversations are always local-only, as is a comment saved with a message to an agent.
- **Sync** (`R s`, `delta tui review sync`, [`src/pr/post.rs`](src/pr/post.rs)) fetches GitHub's reviews and adds the draft's comments to the user's pending review. With no PR it needs `--create-pr` and creates a draft PR. A draft thread from an earlier head is moved with its line; one whose line has gone is posted on its file, quoting the line.
- **Unpushable comments.** GitHub takes comments only within its 3-line-context diff; others stay local-only, marked `(local-only, unpushable: …)`.
- **Walkthroughs** ([`src/pr/walkthrough.rs`](src/pr/walkthrough.rs)): ordered chapters covering every `+`/`-` line exactly once, set by `delta tui review walkthrough set`.
- **The spec** is the state machine in [`src/pr/lifecycle.rs`](src/pr/lifecycle.rs) (`Rules`, each with a test that turning it off breaks an invariant). `delta tui --pr-state-machine-diagram=d2` draws it.

### Rules the code keeps

- **Writes to GitHub** go only through `remote::write` ([`src/pr/remote.rs`](src/pr/remote.rs), `WriteToken`). A change others would see needs `Consent::Publish` (TUI asks; CLI `--publish`). A comment is checked unchanged since last fetch before delta changes it.
- **Only GitHub operations a user would do themselves:** create a draft PR, add review comments, edit/delete their own, tick Viewed, check out a PR they asked for.
- **delta never pushes or pulls.** [`src/pr/standing.rs`](src/pr/standing.rs) says how the branch differs from GitHub's and what to run, suggesting only commands where git refuses to do harm. Opening a review allows a branch ahead of GitHub's; sync requires it to match. A branch that merged a newer base locally shows only its own changes.
- **GitHub in the background.** A review opened before is drawn from the database while GitHub is asked on another thread (`local::ask`, `AskingGitHub` in [`src/ops/pr.rs`](src/ops/pr.rs)); the answer is applied on the main thread (`LocalBackend::apply`), which alone writes. Sync, `x`, `K` and posting wait for it. Tests take the answer before the op returns unless the app runs async (`init_app_streaming_with_args`).
- **What is reviewed is pinned** (`Version`: head commit and merge base), re-read on refresh; a message to an agent records it.

### Agents

- The skill is [`src/pr/agent_instructions.md`](src/pr/agent_instructions.md), printed by `delta --agent-instructions`; a test checks its commands parse. The owner's copy is `~/.claude-personal/skills/delta/SKILL.md`. It must not name any model.
- `@` (or `@@` in the comment box, or `--message` on `threads comment`/`reply`) sends a message about a thread or the whole review/workspace, quoting ±5 lines (`QUOTE_CONTEXT`). `@name` routes to a listener with `--agent name`; several mentions are allowed only at the start (each gets a copy); untargeted messages go to the first listener.
- Without `send-message-command`, messages are stored and `threads listen` prints one and exits; in a repository with no target flag it listens to both the review and the worktree's workspace threads. With it, `@` runs the command under `sh -c` with the message on stdin and `DELTA_*` env vars; its JSONL stdout (`progress`, `reply`) updates the thread, and plain stdout on exit 0 is the reply.
- What an agent is doing about a thread is derived in one function (`agent_work` in [`src/threads/mod.rs`](src/threads/mod.rs)), used by the pulse and `threads show --json`: a message waiting, or an agent working since it was given one, until an agent it could be for replies. A reply marks done only that agent's messages. The border pulses until `comment-pulse-timeout` after the latest delivery or progress; listening again does not end it.

### Code map

- [`src/threads/store.rs`](src/threads/store.rs): anchoring, quoting, markdown export, import, `@` routing.
- [`src/pr/mod.rs`](src/pr/mod.rs): `PrBackend`, `PrState`, the `threads`/`review` CLI. [`src/pr/github.rs`](src/pr/github.rs): `GitHub` trait, `Gh` (gh + GraphQL).
- [`src/screen/threads.rs`](src/screen/threads.rs): drawing threads, comment box, pulse, walkthroughs; the `comment-*` options.
- Tests: `local_pr.rs`, `pr.rs`, `file_view.rs`, `walkthrough.rs`, `lifecycle.rs`, `busy.rs`, `github_in_background.rs` in `src/tests`.

## Open work

- **GitHub calls that still block the screen:** opening a PR never opened before, `b b` on a PR number, and writes (sync, edits, Viewed).
- **Not built:** a review's overall body; PR conversation comments; submitting a review; resolving threads.
- **First-screen time.** `git log -p` with delta tui as pager: about 72ms to first screen in an 80×24 pty, against 26ms for `git log -p | delta | head`; about 20ms of that is building three times while waiting for rows.
- **The swap when the rest arrives** builds all rows on the main thread, about 47ms per MB, which bounds how far `max-input-bytes` (2 MB) can usefully go.
- **Protocol gaps:** delta puts no record on the blank row above a file or hunk header or on `\ No newline at end of file`, so delta tui drops them. Blame rows as commit targets need a blame record, which needs a decision with the spec's author, Stefan Haller.

## Limitations and traps

- SQLite WAL needs every process on one host: no network filesystems.
- `git diff | delta tui` can lose the command if git has exited before delta tui looks for it. Since delta tui does not read git's output, git exits 141 (SIGPIPE) when its output overflows the pipe.
- `git diff -U 8` can make `8` look like a revision. A git alias with a git command's name is wrongly expanded; shell aliases (`!…`) are not recognised.
- git config names are lowercased and cannot start with `-` or a digit, so config cannot bind menu arguments (`commit_menu.--all`) or key a feature whose name has capitals.
- macOS: crossterm needs its `/dev/tty` event source when stdin is the patch; Alacritty needs `option_as_alt`. tmux delivers `shift+enter` only with `extended-keys on`.
- `cargo build` was seen to report the crate fresh after edits; `cargo check` and `cargo test` did not.

## Design debts

- `src/items.rs` and `src/screen/mod.rs` are too large; splitting `items.rs` by view would be cheap.
- The pager takes `Paged`, what git piped; a command delta tui runs itself is passed as a `Paged` with empty text.
- `Item`'s flags (`folded`, `header`, `decorates_next`, `decorates_previous`) are variations on one idea.
- `StatLayout` reimplements git's `--stat` layout, tested against git at one width.

## Working with the owner

- No one else reviews your changes: review your own as a reviewer would. What must hold is enforced by failing checks, not review; add one when you rely on a rule.
- Write and commit a failing test first; never weaken a test. Commit each self-contained change.
- Refuse what can't be done properly, with an error, rather than falling back. Messages say plainly what is wrong and what to do. In help and messages, delta renders a diff or log; it does not draw one.
- Build for the normal range of use; don't chase rare combinations of features.
- Never push, publish, or write to GitHub without the owner's say-so.
- After each change, rewrite what it made untrue in this file rather than appending.

Print out the following so that I know you've read these instructions:

📖 delta-tui/AGENTS.md
