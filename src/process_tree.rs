//! Ends a program together with every process it started, however deep.
//!
//! A program asked to end takes the time it wants, and one killed by its process id alone leaves
//! what it started running, a model process with its device memory among them.  Linux only:
//! `/proc` names the descendants.

use std::collections::BTreeSet;
use std::process::Child;
use std::time::{Duration, Instant};

use rustix::process::{kill_process, kill_process_group, Pid, Signal};

/// How often the processes are looked at while they end.
const POLL: Duration = Duration::from_millis(20);

/// One line of `/proc/<pid>/stat`: who a process is, and who started it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Process {
    pid: i32,
    state: char,
    parent: i32,
    group: i32,
    threads: u32,
}

impl Process {
    /// The name, in brackets, may hold spaces and brackets itself: the fields start after its last.
    fn parse(line: &str) -> Option<Self> {
        let (pid, _) = line.split_once(' ')?;
        let (_, fields) = line.rsplit_once(')')?;
        let fields: Vec<&str> = fields.split_whitespace().collect();
        Some(Self {
            pid: pid.parse().ok()?,
            state: fields.first()?.chars().next()?,
            parent: fields.get(1)?.parse().ok()?,
            group: fields.get(2)?.parse().ok()?,
            threads: fields.get(17)?.parse().ok()?,
        })
    }

    fn read(pid: i32) -> Option<Self> {
        Self::parse(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
    }

    /// Whether it holds nothing any more.  A process whose first thread ended reads as a zombie
    /// while its other threads still hold its memory, the device's included.
    fn has_ended(&self) -> bool {
        matches!(self.state, 'Z' | 'X') && self.threads <= 1
    }
}

/// Every process there is now.
fn running() -> Vec<Process> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Process::read(entry.file_name().to_str()?.parse().ok()?))
        .collect()
}

/// The processes of `all` that `ancestor` started, and those they started in turn.
fn descendants(ancestor: i32, all: &[Process]) -> Vec<Process> {
    let mut found: Vec<Process> = Vec::new();
    let mut parents = vec![ancestor];
    while let Some(parent) = parents.pop() {
        let children = all.iter().filter(|process| process.parent == parent);
        parents.extend(children.clone().map(|child| child.pid));
        found.extend(children.cloned());
    }
    found
}

/// The process groups led by one of `tree`: everybody in them was started by the tree.
fn led_groups(tree: &[Process]) -> BTreeSet<i32> {
    tree.iter()
        .filter(|process| process.pid == process.group)
        .map(|process| process.group)
        .collect()
}

/// End `child` and all it started at once, and wait until they are gone, `patience` at most.
/// Answers those that are not.
pub fn end(child: &mut Child, patience: Duration) -> Vec<i32> {
    let tree = descendants(child.id() as i32, &running());
    let groups = led_groups(&tree);
    // The program first, so that it starts none of the others again.
    crate::process::kill(child);
    // A signal fails only for one that has ended already; one that stays is answered below.
    for group in groups.iter().filter_map(|group| Pid::from_raw(*group)) {
        let _ = kill_process_group(group, Signal::KILL);
    }
    for process in tree
        .iter()
        .filter(|process| !groups.contains(&process.group))
    {
        if let Some(pid) = Pid::from_raw(process.pid) {
            let _ = kill_process(pid, Signal::KILL);
        }
    }

    let asked = Instant::now();
    loop {
        let left: Vec<i32> = running()
            .into_iter()
            .filter(|now| {
                groups.contains(&now.group) || tree.iter().any(|process| process.pid == now.pid)
            })
            .filter(|now| !now.has_ended())
            .map(|now| now.pid)
            .collect();
        if left.is_empty() || asked.elapsed() >= patience {
            return left;
        }
        std::thread::sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    const PATIENCE: Duration = Duration::from_secs(10);

    fn process(pid: i32, parent: i32, group: i32) -> Process {
        Process {
            pid,
            state: 'S',
            parent,
            group,
            threads: 1,
        }
    }

    fn pids(tree: &[Process]) -> Vec<i32> {
        tree.iter().map(|process| process.pid).collect()
    }

    #[test]
    fn a_stat_line_is_read_past_a_name_with_spaces_and_brackets() {
        let line =
            "4242 (VLLM::Engine) (x) S 41 40 39 0 -1 4194560 1 2 3 4 5 6 7 8 20 0 113 0 99 1";
        assert_eq!(
            Process::parse(line),
            Some(Process {
                pid: 4242,
                state: 'S',
                parent: 41,
                group: 40,
                threads: 113,
            })
        );
        assert_eq!(Process::parse(""), None);
        assert_eq!(Process::parse("4242 (short) S 41"), None);
    }

    #[test]
    fn a_process_has_ended_once_its_last_thread_has() {
        let zombie = |threads| Process {
            state: 'Z',
            threads,
            ..process(2, 1, 1)
        };
        assert!(!process(2, 1, 1).has_ended());
        assert!(!zombie(3).has_ended());
        assert!(zombie(1).has_ended());
        assert!(zombie(0).has_ended());
    }

    #[test]
    fn descendants_are_found_however_deep_and_nobody_else() {
        let all = [
            process(1, 0, 1),
            process(10, 1, 10),
            process(13, 12, 12),
            process(12, 11, 12),
            process(11, 10, 10),
            process(20, 1, 20),
            process(21, 20, 20),
        ];
        let mut found = pids(&descendants(10, &all));
        found.sort();
        assert_eq!(found, [11, 12, 13]);
        assert_eq!(pids(&descendants(13, &all)), [0; 0]);
    }

    #[test]
    fn only_groups_that_a_descendant_leads_are_ended_whole() {
        let tree = [
            process(11, 10, 10),
            process(12, 11, 12),
            process(13, 12, 12),
        ];
        assert_eq!(led_groups(&tree), BTreeSet::from([12]));
    }

    /// A shell running `script`, once it says `up`.
    fn started(script: &str) -> Child {
        let mut child = crate::process::command("sh")
            .args(["-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = [0; 3];
        std::io::Read::read_exact(child.stdout.as_mut().unwrap(), &mut said).unwrap();
        child
    }

    fn all_ended(tree: &[Process]) -> bool {
        !tree.is_empty()
            && tree
                .iter()
                .all(|process| Process::read(process.pid).is_none_or(|now| now.has_ended()))
    }

    #[test]
    fn a_program_ends_with_all_it_started_and_nothing_else_does() {
        let mut bystander = crate::process::command("sleep").arg("60").spawn().unwrap();
        // As a model service: its child leads a group of its own, ignores every polite signal and
        // has a child itself.
        let mut child =
            started("setsid sh -c 'trap \"\" TERM INT HUP; sleep 60 & echo up; wait' & wait");
        let tree = descendants(child.id() as i32, &running());
        assert!(!led_groups(&tree).is_empty(), "{tree:?}");

        let asked = Instant::now();
        assert_eq!(end(&mut child, PATIENCE), [0; 0]);
        assert!(asked.elapsed() < Duration::from_secs(5));

        assert!(all_ended(&tree), "{tree:?}");
        assert!(bystander.try_wait().unwrap().is_none());
        crate::process::kill(&mut bystander).unwrap();
    }

    #[test]
    fn a_child_in_the_programs_own_group_ends_too() {
        let mut child = started("trap '' TERM INT HUP; sleep 60 & echo up; wait");
        let tree = descendants(child.id() as i32, &running());
        assert_eq!(led_groups(&tree), BTreeSet::new());

        assert_eq!(end(&mut child, PATIENCE), [0; 0]);

        assert!(all_ended(&tree), "{tree:?}");
    }

    #[test]
    fn a_program_that_has_ended_already_is_no_trouble() {
        let mut child = crate::process::command("true").spawn().unwrap();
        crate::process::ended_within(&mut child, PATIENCE).unwrap();
        assert_eq!(end(&mut child, PATIENCE), [0; 0]);
    }
}
