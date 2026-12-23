//! A program with every process that it starts.
use std::{
    fs, io,
    os::unix::process::CommandExt,
    process::{Child, ChildStdin, ChildStdout, Command, ExitStatus},
};

/// Dropping it ends all of its processes.
///
/// The number of the group is that of its leader, and the kernel gives it to nobody else until the
/// leader has been waited for. So the group is signalled before that, and has no number after it.
pub(super) struct ProcessGroup(Leader);

enum Leader {
    Running(Child),
    Ended(Option<ExitStatus>),
}

impl ProcessGroup {
    pub(super) fn start(command: &mut Command) -> io::Result<Self> {
        let leader = command.process_group(0).spawn()?;
        Ok(Self(Leader::Running(leader)))
    }

    /// The ends of the leader's pipes, for whoever asks first.
    pub(super) fn pipes(&mut self) -> (Option<ChildStdin>, Option<ChildStdout>) {
        match &mut self.0 {
            Leader::Running(leader) => (leader.stdin.take(), leader.stdout.take()),
            Leader::Ended(_) => (None, None),
        }
    }

    /// How the leader ended, if it did. What it has left running ends then, too.
    pub(super) fn exited(&mut self) -> Option<ExitStatus> {
        if let Leader::Running(leader) = &self.0
            && is_unwaited_for(leader.id())
        {
            self.end();
        }
        match self.0 {
            Leader::Running(_) => None,
            Leader::Ended(status) => status,
        }
    }

    fn end(&mut self) {
        let Leader::Running(leader) = &mut self.0 else {
            return;
        };
        let group = format!("-{}", leader.id());
        let killed = Command::new("kill").args(["-KILL", "--", &group]).output();
        if let Err(error) = killed {
            eprintln!("kill process group {group}: {error}");
        }
        // It fails only for a leader that has ended, which is all that is wanted.
        drop(leader.kill());
        self.0 = Leader::Ended(leader.wait().ok());
    }

    #[cfg(test)]
    pub(super) fn leader(&mut self) -> Option<&mut Child> {
        match &mut self.0 {
            Leader::Running(leader) => Some(leader),
            Leader::Ended(_) => None,
        }
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.end();
    }
}

/// Whether a process has ended and its parent has not waited for it yet. To wait would free its
/// number.
fn is_unwaited_for(process: u32) -> bool {
    let line = fs::read_to_string(format!("/proc/{process}/stat")).unwrap_or_default();
    // The name before the state is in parentheses, and may have some itself.
    line.rsplit_once(") ")
        .is_some_and(|(_, state)| state.starts_with('Z'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::wait_until;
    use std::{
        io::{BufRead, BufReader},
        path::Path,
        process::Stdio,
    };

    fn runs(process: u32) -> bool {
        Path::new(&format!("/proc/{process}")).exists() && !is_unwaited_for(process)
    }

    /// A shell that tells the number of a child which would run on, and then does `more`.
    fn start(more: &str) -> (ProcessGroup, u32) {
        let mut command = Command::new("sh");
        command.args(["-c", &format!("sleep 600 & echo $!; {more}")]);
        let started = ProcessGroup::start(command.stdin(Stdio::null()).stdout(Stdio::piped()));
        let mut group = started.expect("start a shell");
        let (_, output) = group.pipes();
        let mut told = String::new();
        let read = BufReader::new(output.expect("its output")).read_line(&mut told);
        read.expect("read what it tells");
        (group, told.trim().parse().expect("a number"))
    }

    fn ends(process: u32) -> bool {
        let gone = wait_until(|| Ok((!runs(process)).then_some(())));
        gone.expect("look").is_some()
    }

    #[test]
    fn a_leader_that_ended_is_told_with_its_status_and_takes_the_others_with_it() {
        let (mut group, child) = start("exit 3");
        let status = wait_until(|| Ok(group.exited())).expect("look");
        assert_eq!(status.and_then(|status| status.code()), Some(3));
        assert!(ends(child));
        // There is no number left that a later signal could go to.
        assert!(group.leader().is_none());
        assert_eq!(group.exited(), status);
        drop(group);
    }

    #[test]
    fn a_dropped_group_ends_with_all_of_its_processes() {
        let (mut group, child) = start("wait");
        assert_eq!(group.exited(), None);
        assert!(runs(child));
        drop(group);
        assert!(ends(child));
    }
}
