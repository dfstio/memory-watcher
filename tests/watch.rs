//! Runs the program against helper processes that use 300 MB each.
//!
//! Each test limits the watcher to its own helpers with `--under <PID>`, so other programs
//! on the computer are never touched.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const HELPER_SIZE: usize = 300 * 1024 * 1024;
const PATIENCE: Duration = Duration::from_secs(15);

/// Not a test: the helper process, started by the tests below.
#[test]
#[ignore = "helper process"]
fn helper() {
    let memory = std::hint::black_box(vec![1_u8; HELPER_SIZE]);
    std::thread::sleep(Duration::from_secs(40));
    drop(memory);
}

/// A shell and the helpers that it has started. All of them end with this value.
struct Group {
    shell: Child,
    helpers: Vec<i32>,
}

impl Group {
    fn start(count: usize) -> Self {
        let script = r#"i=0
            while [ $i -lt "$1" ]; do
                "$0" --ignored --exact helper >/dev/null 2>&1 &
                echo $!
                i=$((i + 1))
            done
            wait"#;
        let mut shell = Command::new("/bin/sh")
            .args(["-c", script])
            .arg(std::env::current_exe().unwrap())
            .arg(count.to_string())
            .stdout(Stdio::piped())
            // The shell reports there that a helper was killed.
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let output = BufReader::new(shell.stdout.take().unwrap());
        let helpers = output
            .lines()
            .take(count)
            .map(|line| line.unwrap().parse().unwrap())
            .collect();
        Group { shell, helpers }
    }

    fn running(&self) -> usize {
        self.helpers.iter().filter(|&&pid| is_running(pid)).count()
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        for &pid in self.helpers.iter().filter(|&&pid| is_running(pid)) {
            // SAFETY: `kill` takes no pointers. The shell has not ended, so it has not
            // released the numbers of its helpers.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        let _ = self.shell.kill();
        let _ = self.shell.wait();
    }
}

fn is_running(pid: i32) -> bool {
    // SAFETY: signal 0 only checks whether the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Runs the watcher until the condition holds for its log, then a little longer.
fn watch(group: &Group, options: &str, done: impl Fn(&str) -> bool) -> String {
    let log = std::env::temp_dir().join(format!("memory-watcher-test-{}", group.shell.id()));
    let mut watcher = Command::new(env!("CARGO_BIN_EXE_memory-watcher"))
        .args(["--under", &group.shell.id().to_string()])
        .args(["--interval", "0.2"])
        .args(options.split_whitespace())
        .stdout(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let read = || std::fs::read_to_string(&log).unwrap();
    while !done(&read()) && start.elapsed() < PATIENCE {
        std::thread::sleep(Duration::from_millis(50));
    }
    // Several more checks, to see that nothing is logged twice.
    std::thread::sleep(Duration::from_secs(1));
    watcher.kill().unwrap();
    watcher.wait().unwrap();
    let text = read();
    std::fs::remove_file(&log).unwrap();
    text
}

fn lines_with(log: &str, text: &str) -> usize {
    log.lines().filter(|line| line.contains(text)).count()
}

#[test]
fn without_stop_a_program_is_only_logged_once() {
    let group = Group::start(1);
    let log = watch(&group, "--max-one 0.2", |log| log.contains("would stop: "));
    assert_eq!(group.running(), 1, "{log}");
    assert_eq!(lines_with(&log, "would stop: "), 1, "{log}");
    assert_eq!(
        lines_with(&log, &format!("(pid {})", group.helpers[0])),
        1,
        "{log}"
    );
    assert!(log.contains("only logging"), "{log}");
}

#[test]
fn with_stop_a_program_is_stopped_and_others_are_left_alone() {
    let group = Group::start(1);
    let outside = Group::start(1);
    let log = watch(&group, "--max-one 0.2 --stop", |log| {
        log.contains("ended: ")
    });
    assert_eq!(group.running(), 0, "{log}");
    assert_eq!(outside.running(), 1, "{log}");
    assert_eq!(lines_with(&log, " stopped: "), 1, "{log}");
    assert_eq!(lines_with(&log, "ended: "), 1, "{log}");
    // Both lines say where the program came from.
    assert_eq!(lines_with(&log, "; started by "), 2, "{log}");
    assert_eq!(lines_with(&log, "; folder of "), 2, "{log}");
    assert!(
        !log.contains(&format!("(pid {})", outside.helpers[0])),
        "{log}"
    );
}

#[test]
fn over_the_total_only_as_many_as_needed_are_stopped() {
    let group = Group::start(3);
    // Three helpers use 0.9 GB, two use 0.6 GB.
    let log = watch(&group, "--max-one 0.5 --max-total 0.7 --stop", |log| {
        log.contains("ended: ")
    });
    assert_eq!(group.running(), 2, "{log}");
    assert_eq!(lines_with(&log, " stopped: "), 1, "{log}");
    assert!(log.contains(", all together "), "{log}");
    assert!(log.contains(", limit 0.7 GB; "), "{log}");
}

#[test]
fn below_the_limits_nothing_is_logged() {
    let group = Group::start(1);
    let start = Instant::now();
    let log = watch(&group, "--max-one 0.7 --max-total 0.7 --stop", |_| {
        start.elapsed() > Duration::from_secs(2)
    });
    assert_eq!(group.running(), 1, "{log}");
    assert_eq!(log.lines().count(), 1, "{log}");
}
