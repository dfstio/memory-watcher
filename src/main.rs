//! Watches the memory use of test programs on macOS.

mod policy;
mod process;

use policy::{Limit, Under};
use process::Process;
use std::collections::HashMap;
use std::io::Write;
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

const GB: f64 = 1_073_741_824.0;
const TIME_BETWEEN_NOTIFICATIONS: Duration = Duration::from_secs(60);

const HELP: &str = "\
Finds test programs that use too much memory, and stops them if asked to.
Watched are Rust and Swift test programs, Python, Node, Bun and Deno.

Usage: memory-watcher [OPTIONS]

  --under <NAME|PID>    Watch only what this program has started. Can be repeated.
                        Without it, all test programs of the current user are watched
  --max-one <GB>        Limit for one program [default: 12]
  --max-total <GB>      Limit for all watched programs together [default: 24]
  --interval <SECONDS>  Time between two checks [default: 5]
  --stop                Stop programs that are over a limit. Without it, they are only logged
  --notify              Also show a notification, at most one a minute
  --once                Print the programs watched now, then exit
  --help                Print this help
  --version             Print the version";

#[derive(Clone, Debug, PartialEq)]
struct Options {
    under: Vec<Under>,
    max_one: u64,
    max_total: u64,
    interval: Duration,
    stop: bool,
    notify: bool,
    once: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            under: Vec::new(),
            max_one: bytes(12.0),
            max_total: bytes(24.0),
            interval: Duration::from_secs(5),
            stop: false,
            notify: false,
            once: false,
        }
    }
}

#[derive(Debug, PartialEq)]
enum Action {
    Watch(Options),
    Print(String),
}

/// A watched process, kept from the first check that sees it until it ends.
struct Watched {
    name: String,
    /// Where it comes from, for the log.
    origin: String,
    memory: u64,
    peak: u64,
    logged: bool,
}

/// Process number and start time.
type Key = (i32, u64);

struct Watcher {
    options: Options,
    watched: HashMap<Key, Watched>,
    notification: Option<Child>,
    notified: Option<Instant>,
}

fn main() -> ExitCode {
    let options = match parse(std::env::args().skip(1)) {
        Ok(Action::Watch(options)) => options,
        Ok(Action::Print(text)) => {
            print(&text);
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("memory-watcher: {error}\nTry --help.");
            return ExitCode::from(2);
        }
    };
    let mut watcher = Watcher::new(options);
    if watcher.options.once {
        watcher.look();
        print(&watcher.table());
        return ExitCode::SUCCESS;
    }
    log(&watcher.greeting());
    loop {
        watcher.check();
        std::thread::sleep(watcher.options.interval);
    }
}

fn parse(args: impl IntoIterator<Item = String>) -> Result<Action, String> {
    let mut options = Options::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--under" => {
                let value = value()?;
                options.under.push(match value.parse() {
                    Ok(pid) => Under::Pid(pid),
                    Err(_) if value.is_empty() => return Err("--under needs a name".into()),
                    Err(_) => Under::Name(value),
                });
            }
            "--max-one" => options.max_one = bytes(positive(&arg, &value()?)?),
            "--max-total" => options.max_total = bytes(positive(&arg, &value()?)?),
            "--interval" => {
                options.interval = Duration::try_from_secs_f64(positive(&arg, &value()?)?)
                    .map_err(|error| format!("{arg}: {error}"))?;
            }
            "--stop" => options.stop = true,
            "--notify" => options.notify = true,
            "--once" => options.once = true,
            "--help" | "-h" => return Ok(Action::Print(HELP.into())),
            "--version" | "-V" => {
                let version = concat!("memory-watcher ", env!("CARGO_PKG_VERSION"));
                return Ok(Action::Print(version.into()));
            }
            _ => return Err(format!("unknown option {arg}")),
        }
    }
    Ok(Action::Watch(options))
}

/// Reads a number of at least 0.1.
fn positive(option: &str, value: &str) -> Result<f64, String> {
    match value.parse::<f64>() {
        Ok(number) if number.is_finite() && number >= 0.1 => Ok(number),
        _ => Err(format!(
            "{option} needs a number of at least 0.1, not {value:?}"
        )),
    }
}

impl Watcher {
    fn new(options: Options) -> Self {
        Watcher {
            options,
            watched: HashMap::new(),
            notification: None,
            notified: None,
        }
    }

    /// Reads all processes and updates the watched ones. Returns those that have ended.
    fn look(&mut self) -> Vec<(Key, Watched)> {
        let processes = process::list();
        let own_pid = std::process::id().cast_signed();
        let mut before = std::mem::take(&mut self.watched);
        for process in processes.values().filter(|process| process.pid != own_pid) {
            // A program whose file was deleted has no path, but may be known already.
            if !policy::is_test_program(process) && !process.path.is_empty() {
                continue;
            }
            let Some(usage) = process::usage(process.pid) else {
                continue;
            };
            let key = (process.pid, usage.started);
            // A known process stays watched, even if its parent has ended since.
            let known = before.remove(&key);
            let Some(mut watched) = known.or_else(|| self.newly_watched(process, &processes))
            else {
                continue;
            };
            watched.memory = usage.memory;
            watched.peak = watched.peak.max(usage.memory).max(usage.peak);
            self.watched.insert(key, watched);
        }
        before.into_iter().collect()
    }

    fn newly_watched(
        &self,
        process: &Process,
        processes: &HashMap<i32, Process>,
    ) -> Option<Watched> {
        if !policy::is_test_program(process) {
            return None;
        }
        let parents = policy::parents(process.pid, processes);
        let under = |parent: &&&Process| self.options.under.iter().any(|u| u.matches(parent));
        let starter = parents.iter().find(under);
        if starter.is_none() && !self.options.under.is_empty() {
            return None;
        }
        let names: Vec<&str> = parents.iter().map(|parent| parent.name()).collect();
        let mut origin = format!("started by {}", names.join(" < "));
        if let Some(folder) = process::folder(process.pid) {
            origin += &format!("; folder {folder}");
        }
        if let Some((starter, folder)) = starter.and_then(|s| Some((s, process::folder(s.pid)?))) {
            origin += &format!("; folder of {} {folder}", starter.name());
        }
        Some(Watched {
            name: process.name().into(),
            origin,
            memory: 0,
            peak: 0,
            logged: false,
        })
    }

    fn check(&mut self) {
        for ((pid, _), ended) in self.look() {
            // Shows how close programs come to the limit.
            if ended.logged || ended.peak > self.options.max_one / 2 {
                let (name, peak) = (&ended.name, gb(ended.peak));
                log(&format!(
                    "ended: {name} (pid {pid}), peak {peak}; {}",
                    ended.origin
                ));
            }
        }

        let running: Vec<(Key, u64)> = self.watched.iter().map(|(k, w)| (*k, w.memory)).collect();
        let memory: Vec<u64> = running.iter().map(|&(_, memory)| memory).collect();
        let Options {
            max_one, max_total, ..
        } = self.options;
        for (i, limit) in policy::over_limits(&memory, max_one, max_total) {
            let limit = match limit {
                Limit::One => format!("limit for one program {}", gb(max_one)),
                Limit::Total => {
                    let total = gb(memory.iter().sum());
                    format!("all together {total}, limit {}", gb(max_total))
                }
            };
            self.act(running[i].0, &limit);
        }
    }

    /// Stops a process or, without `--stop`, only logs it.
    fn act(&mut self, key: Key, limit: &str) {
        let Some(watched) = self.watched.get_mut(&key) else {
            return;
        };
        let (pid, started) = key;
        let result = if self.options.stop {
            match process::kill(pid, started) {
                Ok(()) => "stopped".into(),
                Err(error) => format!("could not stop ({error})"),
            }
        } else {
            String::from("would stop")
        };
        if std::mem::replace(&mut watched.logged, true) {
            return;
        }
        let (name, memory) = (&watched.name, gb(watched.memory));
        let text = format!("{result}: {name} (pid {pid}), {memory}, {limit}");
        log(&format!("{text}; {}", watched.origin));
        if self.options.notify {
            self.show_notification(&text);
        }
    }

    /// Shows a notification without waiting for it, so that a slow system cannot hold up
    /// the checks.
    fn show_notification(&mut self, text: &str) {
        if let Some(child) = &mut self.notification
            && matches!(child.try_wait(), Ok(None))
        {
            return;
        }
        if self
            .notified
            .is_some_and(|time| time.elapsed() < TIME_BETWEEN_NOTIFICATIONS)
        {
            return;
        }
        // The text is an argument, not part of the script, so it cannot run as code.
        self.notification = Command::new("/usr/bin/osascript")
            .args(["-e", "on run arguments"])
            .args([
                "-e",
                "display notification (item 1 of arguments) with title \"Memory watcher\"",
            ])
            .args(["-e", "end run"])
            .arg(text)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok();
        self.notified = Some(Instant::now());
    }

    fn greeting(&self) -> String {
        let options = &self.options;
        let mode = if options.stop {
            "stopping programs over a limit"
        } else {
            "only logging, nothing is stopped"
        };
        let under: Vec<String> = options
            .under
            .iter()
            .map(|under| match under {
                Under::Pid(pid) => format!("pid {pid}"),
                Under::Name(name) => name.clone(),
            })
            .collect();
        let scope = if under.is_empty() {
            String::from("all test programs of this user")
        } else {
            format!("test programs under {}", under.join(", "))
        };
        format!(
            "memory-watcher {} started: {mode}; {scope}; limits {} for one, {} together; every {:?}",
            env!("CARGO_PKG_VERSION"),
            gb(options.max_one),
            gb(options.max_total),
            options.interval
        )
    }

    fn table(&self) -> String {
        let mut rows: Vec<(&Key, &Watched)> = self.watched.iter().collect();
        rows.sort_by_key(|(_, watched)| std::cmp::Reverse(watched.memory));
        let total = gb(rows.iter().map(|(_, watched)| watched.memory).sum());
        let mut table = format!("{} watched programs, {total} together", rows.len());
        for ((pid, _), watched) in rows {
            let (name, memory) = (&watched.name, gb(watched.memory));
            table += &format!("\n{memory:>9}  {name} (pid {pid}); {}", watched.origin);
        }
        table
    }
}

fn bytes(gb: f64) -> u64 {
    (gb * GB) as u64
}

fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / GB)
}

fn log(text: &str) {
    print(&format!("{} {text}", process::local_time()));
}

/// Prints a line. Errors are ignored: a full disk must not end the program.
fn print(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_line(line: &str) -> Result<Action, String> {
        parse(line.split_whitespace().map(String::from))
    }

    #[test]
    fn defaults_only_log() {
        let Ok(Action::Watch(options)) = parse_line("") else {
            panic!("no options must be valid");
        };
        assert_eq!(options, Options::default());
        assert!(!options.stop);
        assert_eq!(options.max_one, 12 * 1024 * 1024 * 1024);
        assert_eq!(options.max_total, 24 * 1024 * 1024 * 1024);
    }

    #[test]
    fn all_options_are_read() {
        let line = "--under agent --under 42 --max-one 0.5 --max-total 2 --interval 1.5 \
                    --stop --notify --once";
        let expected = Options {
            under: vec![Under::Name("agent".into()), Under::Pid(42)],
            max_one: 512 * 1024 * 1024,
            max_total: 2 * 1024 * 1024 * 1024,
            interval: Duration::from_millis(1500),
            stop: true,
            notify: true,
            once: true,
        };
        assert_eq!(parse_line(line), Ok(Action::Watch(expected)));
    }

    #[test]
    fn wrong_options_are_refused() {
        for line in [
            "--under",
            "--max-one",
            "--max-one many",
            "--max-one 0",
            "--max-one -1",
            "--max-one NaN",
            "--max-total inf",
            "--interval 0",
            "--interval 1e300",
            "--stopp",
            "stop",
        ] {
            assert!(parse_line(line).is_err(), "{line}");
        }
        assert!(parse(["--under".into(), String::new()]).is_err());
    }

    #[test]
    fn help_and_version_are_printed() {
        assert_eq!(parse_line("--stop --help"), Ok(Action::Print(HELP.into())));
        assert!(
            matches!(parse_line("--version"), Ok(Action::Print(text)) if text.starts_with("memory-watcher "))
        );
    }
}
