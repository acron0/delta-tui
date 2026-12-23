//! Finding the process that started delta, or that writes to its input, from the process tree,
//! as delta and delta tui both do: a pager's caller is above it, and a command piped to it is
//! beside it. The search is generic over what is looked for: each process's command line is
//! given to a function that says whether it is a match.
//!
//! The process may have exited before the search reaches it, as a command whose output fits in
//! the pipe does as soon as it has written it, so a caller starts the search as early as it can.

use std::collections::HashMap;

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, UpdateKind};

pub type DeltaPid = u32;

/// What a function looking for a process says of a command line.
#[derive(Debug, PartialEq, Eq)]
pub enum ProcessArgs<T> {
    /// The process is the one looked for, and this is what was found in its command line.
    Args(T),
    /// The process is the one looked for but its command line cannot be used: stop looking.
    ArgError,
    /// The process does not match; others may be looked at.
    OtherProcess,
}

/// The process looked for, from the process tree of this process, as `extract_args` decides
/// it from each command line: in turn, its parent and the parent's parents up to three; the
/// process numbered just below it, as a shell usually numbers a pipeline's commands in order;
/// the processes numbered within 10 of it; and on other systems than Linux, where it is slow
/// and seldom finds anything unless `DELTA_CALLING_PROCESS_QUERY_ALL` is set, every process.
/// Among several matching processes, the one closest in the process tree is taken.
pub fn calling_process_cmdline<P, F, T>(mut info: P, extract_args: F) -> Option<T>
where
    P: ProcessInterface,
    F: Fn(&[String]) -> ProcessArgs<T>,
{
    let my_pid = info.my_pid();

    // 1) Try the parent process(es). If delta is set as the pager in git, then git is the parent
    // process. If delta is started by a script check the parent's parent as well.
    let mut current_pid = my_pid;
    'parent_iter: for depth in [1, 2, 3] {
        let parent = match info.parent_process(current_pid) {
            None => {
                break 'parent_iter;
            }
            Some(parent) => parent,
        };
        let parent_pid = parent.pid();

        match extract_args(&parent.cmd()) {
            ProcessArgs::Args(result) => return Some(result),
            ProcessArgs::ArgError => return None,

            // 2) The 1st parent process was something else, this can happen if git output is
            // piped into delta, e.g. `git blame foo.txt | delta`. When the shell sets up the pipe
            // it creates the two processes, the pids are usually consecutive, so naively check if
            // the process with `my_pid - 1` matches.
            ProcessArgs::OtherProcess if depth == 1 => {
                let sibling = info.naive_sibling_process(current_pid);
                if let Some(proc) = sibling
                    && let ProcessArgs::Args(result) = extract_args(&proc.cmd())
                {
                    return Some(result);
                }
            }
            // This check is not done for the parent's parent etc.
            ProcessArgs::OtherProcess => {}
        }
        current_pid = parent_pid;
    }

    /*
    3) Neither parent(s) nor the direct sibling were a match.
    The most likely case is that the input program of the pipe wrote all its data and exited
    before delta started, so no command line can be parsed. Same if the data was piped from an
    input file.

    There might also be intermediary scripts in between or piped input with a gap in pids or
    (rarely) randomized pids, so check processes for the closest match in the process tree.
    The size of this process tree can be reduced by only refreshing selected processes.

    100 /usr/bin/some-terminal-emulator
    124  \_ -shell
    301  |   \_ /usr/bin/git blame src/main.rs
    302  |       \_ wraps_delta.sh
    303  |           \_ delta
    304  |               \_ less --RAW-CONTROL-CHARS --quit-if-one-screen
    125  \_ -shell
    800  |   \_ /usr/bin/git blame src/main.rs
    200  |   \_ delta
    400  |       \_ less --RAW-CONTROL-CHARS --quit-if-one-screen
    126  \_ -shell
    501  |   \_ /bin/sh /wrapper/for/git blame src/main.rs
    555  |   |   \_ /usr/bin/git blame src/main.rs
    502  |   \_ delta
    567  |       \_ less --RAW-CONTROL-CHARS --quit-if-one-screen

    */

    // Also `add` because `A_has_pid101 | delta_has_pid102`, but if A is a wrapper which then
    // calls git (no `exec`), then the final pid of the git process might be 103 or greater.
    let pid_range = my_pid.saturating_sub(10)..my_pid.saturating_add(10);
    for p in pid_range {
        // Processes which were not refreshed do not exist for sysinfo, so by selectively
        // letting it know about processes the `find_sibling..` function will only
        // consider these.
        if info.process(p).is_none() {
            info.refresh_process(p);
        }
    }

    match info.find_sibling_in_refreshed_processes(my_pid, &extract_args) {
        None => {
            #[cfg(not(target_os = "linux"))]
            let full_scan = true;

            // The full scan is expensive on Linux and rarely successful, so disable it by default.
            #[cfg(target_os = "linux")]
            let full_scan = std::env::var("DELTA_CALLING_PROCESS_QUERY_ALL")
                .is_ok_and(|v| !["0", "false", "no"].iter().any(|&n| n == v));

            if full_scan {
                info.refresh_processes();
                info.find_sibling_in_refreshed_processes(my_pid, &extract_args)
            } else {
                None
            }
        }
        some => some,
    }
}

/// A process as the search sees it.
pub trait ProcActions {
    fn cmd(&self) -> Vec<String>;
    fn parent(&self) -> Option<DeltaPid>;
    fn pid(&self) -> DeltaPid;
    fn start_time(&self) -> u64;
}

impl ProcActions for sysinfo::Process {
    fn cmd(&self) -> Vec<String> {
        sysinfo::Process::cmd(self)
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }
    fn parent(&self) -> Option<DeltaPid> {
        sysinfo::Process::parent(self).map(|p| p.as_u32())
    }
    fn pid(&self) -> DeltaPid {
        sysinfo::Process::pid(self).as_u32()
    }
    fn start_time(&self) -> u64 {
        sysinfo::Process::start_time(self)
    }
}

/// The processes as the search sees them: the system's ([`ProcInfo`]), or a test's.
pub trait ProcessInterface {
    type Out: ProcActions;

    fn my_pid(&self) -> DeltaPid;

    fn process(&self, pid: DeltaPid) -> Option<&Self::Out>;
    /// Every process refreshed so far.
    fn processes(&self) -> Vec<(DeltaPid, &Self::Out)>;

    fn refresh_process(&mut self, pid: DeltaPid) -> bool;
    fn refresh_processes(&mut self);

    fn parent_process(&mut self, pid: DeltaPid) -> Option<&Self::Out> {
        self.refresh_process(pid).then_some(())?;
        let parent_pid = self.process(pid)?.parent()?;
        self.refresh_process(parent_pid).then_some(())?;
        self.process(parent_pid)
    }
    fn naive_sibling_process(&mut self, pid: DeltaPid) -> Option<&Self::Out> {
        let sibling_pid = pid - 1;
        self.refresh_process(sibling_pid).then_some(())?;
        self.process(sibling_pid)
    }
    fn find_sibling_in_refreshed_processes<F, T>(
        &mut self,
        pid: DeltaPid,
        extract_args: &F,
    ) -> Option<T>
    where
        F: Fn(&[String]) -> ProcessArgs<T>,
        Self: Sized,
    {
        /*

        $ start_blame_of.sh src/main.rs | delta

        \_ /usr/bin/some-terminal-emulator
        |   \_ common_git_and_delta_ancestor
        |       \_ /bin/sh /opt/git/start_blame_of.sh src/main.rs
        |       |   \_ /bin/sh /opt/some/wrapper git blame src/main.rs
        |       |       \_ /usr/bin/git blame src/main.rs
        |       \_ /bin/sh /opt/some/wrapper delta
        |           \_ delta

        Walk up the process tree of delta and of every matching other process, counting the
        steps along the way.
        Find the common ancestor processes, calculate the distance, and select the one with the
        shortest.

        */

        let this_start_time = self.process(pid)?.start_time();

        let mut pid_distances = HashMap::<DeltaPid, usize>::new();
        let mut collect_parent_pids = |pid, distance| {
            pid_distances.insert(pid, distance);
        };

        iter_parents(self, pid, &mut collect_parent_pids);

        let process_start_time_difference_less_than_3s = |a, b| (a as i64 - b as i64).abs() < 3;

        self.processes()
            .into_iter()
            .filter(|(_, proc)| {
                process_start_time_difference_less_than_3s(this_start_time, proc.start_time())
            })
            .filter_map(|(pid, proc)| match extract_args(&proc.cmd()) {
                ProcessArgs::Args(args) => {
                    let mut length_of_process_chain = usize::MAX;

                    let mut sum_distance = |pid, distance| {
                        if length_of_process_chain == usize::MAX
                            && let Some(distance_to_first_common_parent) = pid_distances.get(&pid)
                        {
                            length_of_process_chain = distance_to_first_common_parent + distance;
                        }
                    };
                    iter_parents(self, pid, &mut sum_distance);

                    if length_of_process_chain == usize::MAX {
                        None
                    } else {
                        Some((length_of_process_chain, args))
                    }
                }
                _ => None,
            })
            .min_by_key(|(distance, _)| *distance)
            .map(|(_, result)| result)
    }
}

/// The system's processes, read with sysinfo.
pub struct ProcInfo {
    info: sysinfo::System,
}

impl ProcInfo {
    pub fn new() -> Self {
        // On Linux sysinfo optimizes for repeated process queries and keeps per-process
        // /proc file descriptors open. This caching is not needed here, so
        // set this to zero (this does nothing on other platforms).
        // Also, there is currently a kernel bug which slows down syscalls when threads are
        // involved (here: the ctrlc handler) and a lot of files are kept open.
        sysinfo::set_open_files_limit(0);

        ProcInfo {
            info: sysinfo::System::new(),
        }
    }
}

impl Default for ProcInfo {
    fn default() -> Self {
        Self::new()
    }
}

/// What is read of a process: its command line, besides its parent and start time, which
/// sysinfo always reads.
fn command_lines() -> ProcessRefreshKind {
    ProcessRefreshKind::nothing().with_cmd(UpdateKind::OnlyIfNotSet)
}

impl ProcessInterface for ProcInfo {
    type Out = sysinfo::Process;

    fn my_pid(&self) -> DeltaPid {
        std::process::id()
    }
    fn refresh_process(&mut self, pid: DeltaPid) -> bool {
        self.info.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
            true,
            command_lines(),
        ) > 0
    }
    fn process(&self, pid: DeltaPid) -> Option<&Self::Out> {
        self.info.process(Pid::from_u32(pid))
    }
    fn processes(&self) -> Vec<(DeltaPid, &Self::Out)> {
        self.info
            .processes()
            .iter()
            .map(|(pid, proc)| (pid.as_u32(), proc))
            .collect()
    }
    fn refresh_processes(&mut self) {
        self.info
            .refresh_processes_specifics(ProcessesToUpdate::All, true, command_lines());
    }
}

/// Walk up the process tree, calling `f` with the pid and the distance to `starting_pid`.
/// Prerequisite: `info.refresh_processes()` has been called.
pub fn iter_parents<P, F>(info: &P, starting_pid: DeltaPid, f: F)
where
    P: ProcessInterface,
    F: FnMut(DeltaPid, usize),
{
    fn inner_iter_parents<P, F>(info: &P, pid: DeltaPid, mut f: F, distance: usize)
    where
        P: ProcessInterface,
        F: FnMut(u32, usize),
    {
        // Probably bad input, not a tree:
        if distance > 2000 {
            return;
        }
        if let Some(proc) = info.process(pid)
            && let Some(pid) = proc.parent()
        {
            f(pid, distance);
            inner_iter_parents(info, pid, f, distance + 1)
        }
    }
    inner_iter_parents(info, starting_pid, f, 1)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[derive(Debug)]
    pub struct FakeProc {
        pid: DeltaPid,
        start_time: u64,
        cmd: Vec<String>,
        ppid: Option<DeltaPid>,
    }

    impl ProcActions for FakeProc {
        fn cmd(&self) -> Vec<String> {
            self.cmd.clone()
        }
        fn parent(&self) -> Option<DeltaPid> {
            self.ppid
        }
        fn pid(&self) -> DeltaPid {
            self.pid
        }
        fn start_time(&self) -> u64 {
            self.start_time
        }
    }

    /// Processes as `(pid, start time, command line, parent)`, the last of them delta.
    #[derive(Debug, Default)]
    pub struct MockProcInfo {
        delta_pid: DeltaPid,
        info: HashMap<DeltaPid, FakeProc>,
    }

    impl MockProcInfo {
        pub fn with(processes: &[(DeltaPid, u64, &str, Option<DeltaPid>)]) -> Self {
            MockProcInfo {
                delta_pid: processes.last().map(|p| p.0).unwrap_or(1),
                info: processes
                    .iter()
                    .map(|&(pid, start_time, cmd, ppid)| {
                        let cmd = cmd.split(' ').map(str::to_owned).collect();
                        (
                            pid,
                            FakeProc {
                                pid,
                                start_time,
                                cmd,
                                ppid,
                            },
                        )
                    })
                    .collect(),
            }
        }
    }

    impl ProcessInterface for MockProcInfo {
        type Out = FakeProc;

        fn my_pid(&self) -> DeltaPid {
            self.delta_pid
        }
        fn process(&self, pid: DeltaPid) -> Option<&Self::Out> {
            self.info.get(&pid)
        }
        fn processes(&self) -> Vec<(DeltaPid, &Self::Out)> {
            self.info.iter().map(|(&pid, proc)| (pid, proc)).collect()
        }
        fn refresh_processes(&mut self) {}
        fn refresh_process(&mut self, _pid: DeltaPid) -> bool {
            true
        }
    }

    /// The file a `git blame` blames, as delta looks for the command it pages.
    fn blamed(args: &[String]) -> ProcessArgs<String> {
        let is_git = args
            .first()
            .and_then(|program| std::path::Path::new(program).file_stem())
            .is_some_and(|stem| stem.eq_ignore_ascii_case("git"));
        match (is_git, args.get(1).map(String::as_str)) {
            (true, Some("blame")) => ProcessArgs::Args(args.last().unwrap().clone()),
            (true, _) => ProcessArgs::ArgError,
            _ => ProcessArgs::OtherProcess,
        }
    }

    #[test]
    fn the_process_looked_for_is_found_above_or_beside_this_one() {
        let parent = MockProcInfo::with(&[
            (2, 100, "-shell", None),
            (3, 100, "git blame hello.txt", Some(2)),
            (4, 100, "delta", Some(3)),
        ]);
        assert_eq!(
            calling_process_cmdline(parent, blamed),
            Some("hello.txt".to_owned())
        );

        let grandparent = MockProcInfo::with(&[
            (2, 100, "-shell", None),
            (3, 100, "git blame hello.txt", Some(2)),
            (4, 100, "call_delta.sh", Some(3)),
            (5, 100, "delta", Some(4)),
        ]);
        assert_eq!(
            calling_process_cmdline(grandparent, blamed),
            Some("hello.txt".to_owned())
        );

        let sibling = MockProcInfo::with(&[
            (2, 100, "-xterm", None),
            (3, 100, "-shell", Some(2)),
            (4, 100, "git blame src/main.rs", Some(3)),
            (5, 100, "delta", Some(3)),
        ]);
        assert_eq!(
            calling_process_cmdline(sibling, blamed),
            Some("src/main.rs".to_owned())
        );

        let indirect_sibling = MockProcInfo::with(&[
            (2, 100, "-xterm", None),
            (3, 100, "-shell", Some(2)),
            (4, 100, "Git.exe blame --correct src/main.abc", Some(3)),
            (
                10,
                100,
                "Git.exe blame --ignored-child src/main.def",
                Some(4),
            ),
            (5, 100, "delta.sh", Some(3)),
            (20, 100, "delta", Some(5)),
        ]);
        assert_eq!(
            calling_process_cmdline(indirect_sibling, blamed),
            Some("src/main.abc".to_owned())
        );

        let indirect_sibling2 = MockProcInfo::with(&[
            (2, 100, "-xterm", None),
            (3, 100, "-shell", Some(2)),
            (4, 100, "wrap src/main.abc", Some(3)),
            (10, 100, "git blame src/main.def", Some(4)),
            (5, 100, "delta.sh", Some(3)),
            (20, 100, "delta", Some(5)),
        ]);
        assert_eq!(
            calling_process_cmdline(indirect_sibling2, blamed),
            Some("src/main.def".to_owned())
        );

        // 3 blame processes, 2 with matching start times, pick the one with lower
        // distance but larger start time difference.
        let indirect_sibling_start_times = MockProcInfo::with(&[
            (2, 100, "-xterm", None),
            (3, 100, "-shell", Some(2)),
            (4, 109, "wrap src/main.abc", Some(3)),
            (10, 109, "git blame src/main.def", Some(4)),
            (20, 100, "wrap1 src/main.abc", Some(3)),
            (21, 100, "wrap2 src/main.def", Some(20)),
            (22, 101, "git blame src/main.not", Some(21)),
            (23, 102, "git blame src/main.this", Some(20)),
            (5, 100, "delta.sh", Some(3)),
            (20, 100, "delta", Some(5)),
        ]);
        assert_eq!(
            calling_process_cmdline(indirect_sibling_start_times, blamed),
            Some("src/main.this".to_owned())
        );
    }

    #[test]
    fn the_real_process_tree_is_walked() {
        // GitHub runs CI tests for arm under qemu where sysinfo can not find the parent process.
        if std::env::vars().any(|(key, _)| key == "CROSS_RUNNER" || key == "QEMU_LD_PREFIX") {
            return;
        }

        let mut info = ProcInfo::new();
        info.refresh_processes();
        let mut ppid_distance = Vec::new();

        iter_parents(&info, std::process::id(), |pid, distance| {
            ppid_distance.push(pid as i32);
            ppid_distance.push(distance as i32)
        });

        assert!(ppid_distance[1] == 1);

        fn find_calling_process(args: &[String], want: &[&str]) -> ProcessArgs<()> {
            if args.iter().any(|have| want.iter().any(|want| want == have)) {
                ProcessArgs::Args(())
            } else {
                ProcessArgs::ArgError
            }
        }

        // Tests that caller is something like "cargo test" or "cargo tarpaulin"
        let find_test = |args: &[String]| find_calling_process(args, &["t", "test", "tarpaulin"]);
        assert_eq!(calling_process_cmdline(info, find_test), Some(()));

        let nonsense = ppid_distance
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join("Y40ii4RihK6lHiK4BDsGSx");

        let find_nothing = |args: &[String]| find_calling_process(args, &[&nonsense]);
        assert_eq!(calling_process_cmdline(ProcInfo::new(), find_nothing), None);
    }
}
