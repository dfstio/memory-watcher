//! Decides which processes are watched and which of them are over a limit. No system calls.

use crate::process::Process;
use std::collections::HashMap;

/// A program whose children are watched.
#[derive(Clone, Debug, PartialEq)]
pub enum Under {
    Pid(i32),
    Name(String),
}

impl Under {
    pub fn matches(&self, process: &Process) -> bool {
        match self {
            Under::Pid(pid) => process.pid == *pid,
            Under::Name(name) => {
                process.name().eq_ignore_ascii_case(name) || process.comm.eq_ignore_ascii_case(name)
            }
        }
    }
}

/// The limit that a process is over.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Limit {
    One,
    Total,
}

/// Whether a process is a test program or a script interpreter.
pub fn is_test_program(process: &Process) -> bool {
    let name = process.name();
    is_rust_test(name)
        || matches!(name, "xctest" | "swiftpm-testing-helper")
        // Interpreters inside apps are helpers of these apps.
        || (is_interpreter(name) && !process.path.starts_with("/Applications/"))
}

/// Cargo ends the names of test programs with `-` and 16 hex digits. Their folder differs
/// between Cargo versions. Documentation tests are named `rust_out`.
fn is_rust_test(name: &str) -> bool {
    name == "rust_out"
        || name.rsplit_once('-').is_some_and(|(stem, hash)| {
            !stem.is_empty()
                && hash.len() == 16
                && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

fn is_interpreter(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("python") || matches!(name.as_str(), "node" | "bun" | "deno")
}

/// The parents of a process, nearest first.
pub fn parents(pid: i32, processes: &HashMap<i32, Process>) -> Vec<&Process> {
    let mut parents: Vec<&Process> = Vec::new();
    let mut next = processes.get(&pid).map(|process| process.parent);
    while let Some(parent) = next.and_then(|pid| processes.get(&pid)) {
        // The list is not read in one instant, so it could contain a circle.
        if parent.pid == pid || parents.iter().any(|seen| seen.pid == parent.pid) {
            break;
        }
        parents.push(parent);
        next = Some(parent.parent);
    }
    parents
}

/// The processes to act on, as positions in `memory`: each one over the limit for one
/// program, then the largest others until the rest is within the limit for all together.
pub fn over_limits(memory: &[u64], max_one: u64, max_total: u64) -> Vec<(usize, Limit)> {
    let mut order: Vec<usize> = (0..memory.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(memory[i]));
    let mut rest: u64 = memory.iter().sum();
    let mut over = Vec::new();
    for i in order {
        let limit = if memory[i] > max_one {
            Limit::One
        } else if rest > max_total {
            Limit::Total
        } else {
            break;
        };
        rest -= memory[i];
        over.push((i, limit));
    }
    over
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(path: &str) -> Process {
        Process {
            path: path.into(),
            ..Process::default()
        }
    }

    fn table(processes: &[(i32, i32, &str)]) -> HashMap<i32, Process> {
        processes
            .iter()
            .map(|&(pid, parent, comm)| {
                let comm = comm.into();
                let process = Process {
                    pid,
                    parent,
                    comm,
                    path: String::new(),
                };
                (pid, process)
            })
            .collect()
    }

    #[test]
    fn test_programs_are_recognized() {
        for path in [
            "/work/target/debug/deps/parser-0123456789abcdef",
            "/work/target/debug/build/parser/0123456789abcdef/out/my-parser-fedcba9876543210",
            "/private/tmp/rustdoctest0/rust_out",
            "/usr/local/bin/python3",
            "/usr/local/bin/python3.14",
            "/Library/Frameworks/Python.framework/Versions/3.14/Resources/Python.app/Contents/MacOS/Python",
            "/usr/local/bin/node",
            "/usr/local/bin/bun",
            "/usr/local/bin/deno",
            "/Applications/Xcode.app/Contents/Developer/usr/bin/xctest",
        ] {
            assert!(is_test_program(&at(path)), "{path}");
        }
    }

    #[test]
    fn other_programs_are_not() {
        for path in [
            "",
            "/bin/zsh",
            "/work/target/debug/parser",
            "/work/target/debug/parser-0123456789abcde",
            "/work/target/debug/parser-0123456789abcdef0",
            "/work/target/debug/parser-0123456789ABCDEF",
            "/work/target/debug/parser-integration-test1",
            "/work/target/debug/-0123456789abcdef",
            "/usr/local/bin/nodeless",
            "/usr/local/bin/cargo",
            "/Applications/Editor.app/Contents/Resources/node",
            "/Applications/Editor.app/Contents/MacOS/Editor",
        ] {
            assert!(!is_test_program(&at(path)), "{path}");
        }
    }

    #[test]
    fn parents_are_listed_nearest_first() {
        let table = table(&[
            (1, 0, "launchd"),
            (10, 1, "agent"),
            (11, 10, "zsh"),
            (12, 11, "node"),
        ]);
        let pids = |pid| {
            parents(pid, &table)
                .iter()
                .map(|p| p.pid)
                .collect::<Vec<_>>()
        };
        assert_eq!(pids(12), [11, 10, 1]);
        assert_eq!(pids(1), [0; 0]);
        assert_eq!(pids(99), [0; 0]);
    }

    #[test]
    fn a_circle_of_parents_ends() {
        let table = table(&[(10, 11, "a"), (11, 12, "b"), (12, 11, "c")]);
        let pids: Vec<i32> = parents(10, &table).iter().map(|p| p.pid).collect();
        assert_eq!(pids, [11, 12]);
        let pids: Vec<i32> = parents(11, &table).iter().map(|p| p.pid).collect();
        assert_eq!(pids, [12]);
    }

    #[test]
    fn a_named_program_matches_by_number_short_name_or_file_name() {
        let process = Process {
            pid: 10,
            parent: 1,
            comm: "agent".into(),
            path: "/opt/agent/versions/1.2.3".into(),
        };
        assert!(Under::Pid(10).matches(&process));
        assert!(!Under::Pid(1).matches(&process));
        assert!(Under::Name("Agent".into()).matches(&process));
        assert!(Under::Name("1.2.3".into()).matches(&process));
        assert!(!Under::Name("age".into()).matches(&process));
    }

    #[test]
    fn nothing_is_over_at_exactly_the_limits() {
        assert_eq!(over_limits(&[], 12, 24), []);
        assert_eq!(over_limits(&[12, 12], 12, 24), []);
    }

    #[test]
    fn each_program_over_its_limit_is_found() {
        assert_eq!(
            over_limits(&[5, 13, 1, 45], 12, 24),
            [(3, Limit::One), (1, Limit::One)]
        );
    }

    #[test]
    fn the_largest_go_first_when_only_the_total_is_over() {
        assert_eq!(over_limits(&[8, 9, 8], 12, 24), [(1, Limit::Total)]);
        assert_eq!(
            over_limits(&[10, 11, 10, 12], 12, 24),
            [(3, Limit::Total), (1, Limit::Total)]
        );
    }

    #[test]
    fn programs_over_their_own_limit_do_not_count_towards_the_total() {
        assert_eq!(over_limits(&[12, 100, 12], 12, 24), [(1, Limit::One)]);
        assert_eq!(
            over_limits(&[12, 100, 12, 1], 12, 24),
            [(1, Limit::One), (0, Limit::Total)]
        );
    }
}
