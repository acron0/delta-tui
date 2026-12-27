//! Messages to agents about a workspace's or a review's threads, and what agents write back:
//! progress, replies and answers. Both keep their threads and messages in the same tables (see
//! [`super::db`]), so this is one implementation for both: they differ only in what [`About`]
//! says, and in how their threads are printed in a message, which callers give.

use super::{
    Answered, Working,
    db::{self, Db, Target},
    store::{
        SendMessageContext, StartedMessage, StoredComment, StoredMessage, StoredThread,
        answer_whole_message, answered_messages, finish_pr_messages, message_matches_listener,
        message_recipients, new_id, replace_unfinished, respond_to_thread_message, set_pr_progress,
        spawn_send_message_command_in, undeliver_messages, working_messages,
    },
};
use crate::pr::local::Version;
use crate::{Res, error::Error};
use git2::Oid;
use std::path::{Path, PathBuf};

/// A workspace's or a review's threads and messages, as stored.
#[derive(Default)]
pub(crate) struct Stored {
    pub threads: Vec<StoredThread>,
    pub messages: Vec<StoredMessage>,
}

/// What a target's messages are about, as messages and the commands in them say it.
pub(crate) enum About {
    /// The workspace at `root`: a git worktree's, on `branch` if it is on one, or else a
    /// directory's outside git.
    Workspace {
        root: PathBuf,
        in_git_repo: bool,
        branch: Option<String>,
    },
    /// The review of the branch `head` into `base`, in a repository whose worktree is `workdir`,
    /// if it has one.
    Review {
        head: String,
        base: String,
        workdir: Option<PathBuf>,
    },
}

impl About {
    /// What `delta tui threads` is given to act on the target.
    fn flags(&self) -> String {
        match self {
            About::Workspace {
                in_git_repo: true, ..
            } => "--workspace".to_owned(),
            About::Workspace { root, .. } => {
                format!("--root {}", shell_words::quote(&root.to_string_lossy()))
            }
            About::Review { head, base, .. } => format!("--head {head} --base {base}"),
        }
    }

    /// What the target is called in messages.
    fn name(&self) -> &'static str {
        match self {
            About::Workspace { .. } => "workspace",
            About::Review { .. } => "review",
        }
    }

    /// What `delta tui threads reply` is given for an agent's reply, which is local-only, and
    /// what a message says of it: a reply in a review is local-only only with `--local`.
    fn reply_flags(&self) -> (String, &'static str) {
        match self {
            About::Workspace { .. } => (self.flags(), ""),
            About::Review { .. } => (format!("{} --local", self.flags()), "local-only, "),
        }
    }

    /// The first line of `message`, saying who sent it about what.
    fn heading(&self, message: &Message) -> String {
        let about = match &message.thread {
            Some(thread) => format!(", about thread {thread}"),
            None => String::new(),
        };
        match self {
            About::Workspace { root, .. } => {
                let name = root
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("workspace");
                format!(
                    "# Message from {} on workspace {name} ({}){about}",
                    message.from,
                    self.flags()
                )
            }
            About::Review { head, base, .. } => {
                let at = match message.version {
                    Some(version) => format!(" at {}", &version.head.to_string()[..7]),
                    None => String::new(),
                };
                format!(
                    "# Message from {} on {head} into {base}{at}{about}",
                    message.from
                )
            }
        }
    }
}

/// A message from the person to an agent.
#[derive(Clone)]
pub(crate) struct Message {
    pub id: String,
    pub from: String,
    pub body: String,
    /// The thread the message is about, if it is about one rather than the whole target.
    pub thread: Option<String>,
    /// The agent the message is for, if it is for one.
    pub to: Option<String>,
    /// For a review, the commits its diff was of when the message was sent.
    pub version: Option<Version>,
}

/// The messages to agents about a workspace's or a review's threads, and the comments agents
/// write in its threads.
pub(crate) struct Messages {
    /// The database.
    path: PathBuf,
    target: Target,
    /// Who sends the messages: the author of the comments agents write.
    reviewer: String,
    about: About,
}

impl Messages {
    pub fn new(path: PathBuf, target: Target, reviewer: String, about: About) -> Self {
        Self {
            path,
            target,
            reviewer,
            about,
        }
    }

    /// The database the messages are in.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn reviewer(&self) -> &str {
        &self.reviewer
    }

    /// The target's threads and messages.
    pub fn read(&self) -> Res<Stored> {
        let Some(mut db) = Db::open_existing(&self.path)? else {
            return Ok(Stored::default());
        };
        let path = db.path().to_owned();
        let sql = |e| db::sql_error(&path, e);
        db.read(|tx| match self.target.id(tx).map_err(sql)? {
            None => Ok(Stored::default()),
            Some(id) => Ok(Stored {
                threads: db::load_threads(tx, id).map_err(sql)?,
                messages: db::load_messages(tx, id).map_err(sql)?,
            }),
        })
    }

    /// Change the target's threads and messages as `change` says.
    pub fn update(&self, change: impl FnOnce(&mut Stored)) -> Res<()> {
        let mut db = Db::open(&self.path)?;
        let path = db.path().to_owned();
        let sql = |e| db::sql_error(&path, e);
        db.write(|tx| {
            let id = self.target.id_or_insert(tx).map_err(sql)?;
            let mut stored = Stored {
                threads: db::load_threads(tx, id).map_err(sql)?,
                messages: db::load_messages(tx, id).map_err(sql)?,
            };
            change(&mut stored);
            db::save_threads(tx, id, &stored.threads).map_err(sql)?;
            db::save_messages(tx, id, &stored.messages).map_err(sql)
        })
    }

    /// Send `body` to an agent about `thread`, or the whole target, tagged with `label`, for a
    /// review as it is at `version`: a copy to each agent it mentions at its start. When
    /// `command`, `send-message-command`, is given, it is started for each copy, given the
    /// message with the thread, or every thread, as `threads_markdown` prints it.
    pub fn send(
        &self,
        body: &str,
        thread: Option<&str>,
        version: Option<Version>,
        command: Option<&str>,
        label: Option<&str>,
        threads_markdown: impl FnOnce() -> Res<String>,
    ) -> Res<Vec<StartedMessage>> {
        let thread_commit = match thread {
            Some(id) => {
                let stored = self.read()?;
                let thread = stored.threads.iter().find(|t| t.id == id).ok_or_else(|| {
                    Error::Threads(format!("Couldn't send the message: no thread {id}"))
                })?;
                commit_of(thread)
            }
            None => None,
        };
        let recipients = message_recipients(body)?;
        let run = match command {
            Some(command) => Some((command, threads_markdown()?)),
            None => None,
        };
        let commit = version.map(|v| v.head.to_string()).or(thread_commit);
        let flags = self.about.flags();
        let now = chrono::Local::now().fixed_offset();
        let mut to_store = vec![];
        let mut started = vec![];
        for to in recipients {
            let id = new_id();
            let delivered_at = match &run {
                Some((command, threads)) => {
                    let message = Message {
                        id: id.clone(),
                        from: self.reviewer.clone(),
                        body: body.to_owned(),
                        thread: thread.map(str::to_owned),
                        to: to.clone(),
                        version,
                    };
                    let (dir, branch) = match &self.about {
                        About::Workspace { root, branch, .. } => (root, branch.as_deref()),
                        About::Review { head, workdir, .. } => (
                            workdir.as_ref().ok_or(Error::NoRepoWorkdir)?,
                            Some(head.as_str()),
                        ),
                    };
                    let ctx = SendMessageContext {
                        branch,
                        agent: to.as_deref(),
                        commit: commit.as_deref(),
                        thread,
                        target: &flags,
                    };
                    let spawned = spawn_send_message_command_in(
                        dir,
                        &ctx,
                        command,
                        &self.message_markdown(&message, threads, true),
                    )?;
                    started.push(StartedMessage {
                        message_id: id.clone(),
                        thread_id: thread.map(str::to_owned),
                        agent: to.clone(),
                        spawned,
                    });
                    Some(now)
                }
                None => None,
            };
            to_store.push(StoredMessage {
                id,
                body: body.to_owned(),
                thread: thread.map(str::to_owned),
                to,
                commit: version.map(|v| v.head.to_string()).unwrap_or_default(),
                merge_base: version
                    .map(|v| v.merge_base.to_string())
                    .unwrap_or_default(),
                created_at: now,
                delivered_at,
                done_at: None,
                label: label.map(str::to_owned),
                progress: None,
                answer: None,
            });
        }
        self.update(|stored| stored.messages.extend(to_store))?;
        Ok(started)
    }

    /// Send an agent a message asking it to respond to `thread_id`, whose latest comment is
    /// `comment`, as saving a comment with a message does in delta tui. The message waits for
    /// `threads listen`: `send-message-command` is not run.
    pub fn ask_to_respond(
        &self,
        thread_id: &str,
        comment: &str,
        version: Option<Version>,
    ) -> Res<()> {
        let body = respond_to_thread_message(comment);
        self.send(&body, Some(thread_id), version, None, None, || {
            unreachable!("no command is run")
        })?;
        Ok(())
    }

    /// `message` as `delta tui threads listen` prints it, or, `in_band`, as
    /// `send-message-command` is given it: who sent it about what, what it says, then `threads`,
    /// the thread it is about, or every thread, as markdown, then how to answer it.
    pub fn message_markdown(&self, message: &Message, threads: &str, in_band: bool) -> String {
        let mut out = format!("{}\n\n{}\n", self.about.heading(message), message.body);
        let deleted = threads.is_empty() && message.thread.is_some();
        if deleted {
            out += "\nThe thread has been deleted since.\n";
        }
        out += threads;
        if deleted {
            return out;
        }
        if in_band && message.thread.is_some() {
            out += "\nAnswer directly in your response; your answer will be posted as a reply in \
                    this thread. Do not run `delta tui threads reply` or `delta tui threads \
                    progress`.\n";
            return out;
        }
        let agent = message.to.as_deref().unwrap_or("<your-name>");
        let flags = self.about.flags();
        let (reply_flags, local_only) = self.about.reply_flags();
        out += &match message.thread.as_deref() {
            Some(thread) => format!(
                "\nWhile you work, show your progress in the thread at each step, not only at the \
                 start, with what you have done so far, and what you are doing now, on stdin. \
                 Each progress replaces the last, and your reply replaces it:\n\n\
                 ```sh\n\
                 delta tui threads progress {thread} {flags} --agent {agent} <<'EOF'\n\
                 <your progress>\n\
                 EOF\n\
                 ```\n\
                 \nTo answer, reply in the thread, {local_only}with the reply on stdin:\n\n\
                 ```sh\n\
                 delta tui threads reply {thread} {reply_flags} --agent {agent} <<'EOF'\n\
                 <your reply>\n\
                 EOF\n\
                 ```\n"
            ),
            None => format!(
                "\nWhile you work, show your progress in the bottom bar at each step, not only at \
                 the start, with what you have done so far, and what you are doing now, on stdin. \
                 Each progress replaces the last:\n\n\
                 ```sh\n\
                 delta tui threads progress {flags} --agent {agent} <<'EOF'\n\
                 <your progress>\n\
                 EOF\n\
                 ```\n\
                 \nTo answer a comment, reply in its thread, with the reply on stdin:\n\n\
                 ```sh\n\
                 delta tui threads reply <thread-id> {reply_flags} --agent {agent} <<'EOF'\n\
                 <your reply>\n\
                 EOF\n\
                 ```\n\
                 \nTo answer the message itself, reply with no thread id. Your answer shows in the \
                 bottom bar, so keep it short:\n\n\
                 ```sh\n\
                 delta tui threads reply {flags} --agent {agent} <<'EOF'\n\
                 <your answer>\n\
                 EOF\n\
                 ```\n\
                 \nIf you don't answer the message itself, clear the bottom bar when you have \
                 finished:\n\n\
                 ```sh\n\
                 delta tui threads progress {flags} --done\n\
                 ```\n"
            ),
        };
        out
    }

    /// The messages for `agent` that no `listen` has printed, marked printed.
    pub fn take(&self, agent: Option<&str>) -> Res<Vec<Message>> {
        let waiting = |m: &StoredMessage| {
            message_matches_listener(m.to.as_deref(), agent) && m.delivered_at.is_none()
        };
        // Looked for first without writing, which would wake every listener.
        if !self.read()?.messages.iter().any(waiting) {
            return Ok(vec![]);
        }
        let now = chrono::Local::now().fixed_offset();
        let mut taken = vec![];
        let mut unreadable = None;
        self.update(|stored| {
            for message in stored.messages.iter_mut().filter(|m| waiting(m)) {
                let version = match version_of(message) {
                    Ok(version) => version,
                    Err(e) => {
                        unreadable = Some(e);
                        continue;
                    }
                };
                message.delivered_at = Some(now);
                taken.push(Message {
                    id: message.id.clone(),
                    from: self.reviewer.clone(),
                    body: message.body.clone(),
                    thread: message.thread.clone(),
                    to: message.to.clone(),
                    version,
                });
            }
        })?;
        if let Some(e) = unreadable {
            self.undeliver(&taken)?;
            return Err(e);
        }
        Ok(taken)
    }

    /// Make `messages`, which `listen` took but couldn't print, waiting again.
    pub fn undeliver(&self, messages: &[Message]) -> Res<()> {
        let ids: Vec<&str> = messages.iter().map(|m| m.id.as_str()).collect();
        self.update(|stored| undeliver_messages(&mut stored.messages, &ids))
    }

    /// Write `body` as `agent`'s unfinished comment in the thread `thread_id`, local-only, in
    /// place of its unfinished comment there, if it has one. Its reply replaces it.
    pub fn progress(
        &self,
        thread_id: &str,
        body: &str,
        agent: Option<&str>,
        session: Option<&str>,
    ) -> Res<()> {
        if agent.is_none() && matches!(self.about, About::Review { .. }) {
            return Err(Error::Threads(
                "Couldn't write the progress: give --agent".to_owned(),
            ));
        }
        let comment = self.agent_comment(body, agent, session, true);
        if !self.put_agent_comment(thread_id, comment, None)? {
            return Err(Error::Threads(format!(
                "Couldn't write the progress: there is no thread {thread_id}"
            )));
        }
        Ok(())
    }

    /// Record `agent`'s progress, written to `send-message-command`'s output, in the thread
    /// `thread_id`, if it is still there, or on the message about the whole target.
    pub fn record_progress(&self, thread_id: Option<&str>, body: &str, agent: &str) -> Res<()> {
        match thread_id {
            Some(thread_id) => {
                let comment = self.agent_comment(body, Some(agent), None, true);
                self.put_agent_comment(thread_id, comment, None)?;
                Ok(())
            }
            None => self.update(|stored| {
                set_pr_progress(&mut stored.messages, "agent", body, Some(agent));
            }),
        }
    }

    /// Record `agent`'s reply, written to `send-message-command`'s output, in the thread
    /// `thread_id`, if it is still there, and mark the message `message_id` done.
    pub fn record_reply(
        &self,
        thread_id: &str,
        body: &str,
        agent: &str,
        message_id: &str,
    ) -> Res<()> {
        let comment = self.agent_comment(body, Some(agent), None, false);
        self.put_agent_comment(thread_id, comment, Some(message_id))?;
        Ok(())
    }

    /// A local-only comment saying `body`, by `agent`.
    fn agent_comment(
        &self,
        body: &str,
        agent: Option<&str>,
        session: Option<&str>,
        unfinished: bool,
    ) -> StoredComment {
        StoredComment {
            id: new_id(),
            review: None,
            author: self.reviewer.clone(),
            agent: agent.map(str::to_owned),
            session: session.map(str::to_owned),
            body: body.to_owned(),
            created_at: chrono::Local::now().fixed_offset(),
            github: None,
            url: None,
            posting_since: None,
            reactions: vec![],
            unfinished,
        }
    }

    /// Put `comment` in the thread `thread_id` in place of its agent's unfinished comment there,
    /// if it has one, and mark the message `done` done, if given. Returns whether the thread is
    /// there.
    fn put_agent_comment(
        &self,
        thread_id: &str,
        comment: StoredComment,
        done: Option<&str>,
    ) -> Res<bool> {
        let now = chrono::Local::now().fixed_offset();
        let mut found = false;
        self.update(|stored| {
            if let Some(thread) = stored.threads.iter_mut().find(|t| t.id == thread_id) {
                replace_unfinished(thread, comment);
                found = true;
            }
            if let Some(done) = done
                && let Some(m) = stored.messages.iter_mut().find(|m| m.id == done)
            {
                m.done_at = Some(now);
            }
        })?;
        Ok(found)
    }

    /// Mark the message `message_id` done, removing the agent's unfinished comment in the thread
    /// `thread_id` if `remove_unfinished`.
    pub fn finish(
        &self,
        message_id: &str,
        thread_id: Option<&str>,
        remove_unfinished: bool,
    ) -> Res<()> {
        let now = chrono::Local::now().fixed_offset();
        self.update(|stored| {
            if let Some(m) = stored.messages.iter_mut().find(|m| m.id == message_id) {
                m.done_at = Some(now);
            }
            if remove_unfinished
                && let Some(id) = thread_id
                && let Some(thread) = stored.threads.iter_mut().find(|t| t.id == id)
            {
                thread.comments.retain(|c| !c.unfinished);
            }
        })
    }

    /// Remove the message `message_id`, as when `send-message-command` fails before writing
    /// anything.
    pub fn discard(&self, message_id: &str) -> Res<()> {
        self.update(|stored| stored.messages.retain(|m| m.id != message_id))
    }

    /// Record `agent`'s progress on the latest message about the whole target, for the bottom
    /// bar.
    pub fn whole_progress(&self, body: &str, agent: Option<&str>) -> Res<()> {
        let body = body.trim();
        if body.is_empty() {
            return Err(Error::Threads(
                "Progress message cannot be empty".to_owned(),
            ));
        }
        self.update(|stored| set_pr_progress(&mut stored.messages, "agent", body, agent))
    }

    /// Record `agent`'s answer to the latest message about the whole target, for the bottom bar.
    pub fn answer(&self, body: &str, agent: Option<&str>) -> Res<()> {
        let mut result = Ok(());
        self.update(|stored| {
            result = answer_whole_message(&mut stored.messages, body, agent, self.about.name());
        })?;
        result.map_err(Error::Threads)
    }

    /// Mark the messages about the whole target done, clearing the bottom bar.
    pub fn finish_whole(&self) -> Res<()> {
        self.update(|stored| finish_pr_messages(&mut stored.messages))
    }

    /// The messages agents are working on, or that wait for an agent.
    pub fn working(&self) -> Res<Vec<Working>> {
        Ok(working_messages(&self.read()?.messages))
    }

    /// Agents' answers to messages about the whole target.
    pub fn answers(&self) -> Res<Vec<Answered>> {
        Ok(answered_messages(&self.read()?.messages))
    }
}

/// The commit `thread` is on, if it is on one.
fn commit_of(thread: &StoredThread) -> Option<String> {
    let anchor = &thread.anchor;
    anchor
        .commit_anchor
        .as_ref()
        .map(|c| c.oid.as_str())
        .filter(|oid| !oid.is_empty())
        .or_else(|| (!anchor.commit.is_empty()).then_some(anchor.commit.as_str()))
        .map(str::to_owned)
}

/// For a message about a review, the commits the review's diff was of when it was sent.
fn version_of(message: &StoredMessage) -> Res<Option<Version>> {
    if message.commit.is_empty() && message.merge_base.is_empty() {
        return Ok(None);
    }
    let oid = |id: &str| {
        Oid::from_str(id).map_err(|e| {
            Error::Threads(format!(
                "Couldn't read message {}: {id} is not a commit id: {e}",
                message.id
            ))
        })
    };
    Ok(Some(Version {
        head: oid(&message.commit)?,
        merge_base: oid(&message.merge_base)?,
    }))
}

/// Wait for messages for `agent` that no `listen` has printed in any of `targets`, waking when
/// another delta commits to one of their databases. Each is given with the index of its target.
pub(crate) fn wait(targets: &[&Messages], agent: Option<&str>) -> Res<Vec<(usize, Message)>> {
    // Before looking, so that a message sent after looking is waited for.
    let mut commits = db::Commits::new(targets.iter().map(|t| t.path().to_owned()))?;
    loop {
        let mut messages = vec![];
        for (i, target) in targets.iter().enumerate() {
            messages.extend(target.take(agent)?.into_iter().map(|m| (i, m)));
        }
        if !messages.is_empty() {
            return Ok(messages);
        }
        commits.wait()?;
    }
}
