# memory-watcher

A small macOS program that finds test programs using too much memory, and stops them if you ask it to.

A test with an endless loop can fill the memory of a computer within minutes. When memory and swap are full, macOS can freeze or restart. memory-watcher checks every few seconds and acts long before that.

By default it **only logs** what it would stop.

## What it watches

- Rust test programs, recognized by the name that Cargo gives them
- Swift test programs (`xctest`, `swiftpm-testing-helper`)
- Python, Node, Bun and Deno, except those inside apps in `/Applications`

It only sees programs of the user who runs it. With `--under`, it watches only what the named programs have started, directly or through other programs. That is useful for editors, build servers or agents that run tests on their own.

## Limits

| Limit | Default | What happens |
|---|---|---|
| One program | 12 GB | Each program over it is stopped |
| All watched programs together | 24 GB | The largest are stopped until the rest is within the limit |

Memory includes compressed and swapped memory, like the MEM column of `top`. 1 GB is 1,024³ bytes.

## Install

You need Rust, installed with [rustup](https://rustup.rs), and Apple's command line tools.

```sh
./install.sh --under my-agent --notify
```

This builds the program, installs it to `~/.cargo/bin`, and starts it now and at each login. All options are passed on to the program. Run it again to change them.

Start without `--stop` and read the log for a while. When the limits fit your work, install it again with `--stop`.

For example, to stop runaway tests that Claude or Antigravity have started:

```sh
./install.sh --under claude --under Antigravity --notify --stop
```

## Options

| Option | Meaning |
|---|---|
| `--under <NAME\|PID>` | Watch only what this program has started. Can be repeated. Upper and lower case are the same |
| `--max-one <GB>` | Limit for one program (default 12) |
| `--max-total <GB>` | Limit for all watched programs together (default 24) |
| `--interval <SECONDS>` | Time between two checks (default 5) |
| `--stop` | Stop programs that are over a limit |
| `--notify` | Also show a notification, at most one a minute |
| `--once` | Print the programs watched now, then exit |

To see what would be watched, without installing anything:

```sh
cargo run --release -- --once --under my-agent
```

## Log

The log is `~/Library/Logs/memory-watcher.log`. Each program is logged once when it goes over a limit, and again when it ends:

```text
2030-01-31 12:00:05 would stop: parser-0123456789abcdef (pid 4242), 12.3 GB, limit for one program 12.0 GB; started by cargo < zsh < my-agent < launchd; folder /work/parser; folder of my-agent /work
2030-01-31 12:07:40 ended: parser-0123456789abcdef (pid 4242), peak 18.9 GB; started by cargo < zsh < my-agent < launchd; folder /work/parser; folder of my-agent /work
```

Programs that used more than half of the limit for one program are also logged when they end. This shows whether the limit fits.

The log holds program names and folders. Command-line arguments are never read, because they can contain secrets.

## Uninstall

```sh
launchctl bootout "gui/$(id -u)/memory-watcher"
rm ~/Library/LaunchAgents/memory-watcher.plist
cargo uninstall memory-watcher
```

## What it does not do

- It does not repair the test. It only keeps the computer usable.
- It stops the program itself, not the script or tool that started it. A tool that starts the same test again will see it stopped again.
- With `--under`, a program that is detached from its parent within the first few seconds is not found.
- It does not watch other programs, such as compilers or virtual machines.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The end-to-end tests start helper processes of 300 MB each and stop only those.

## License

[Apache License 2.0](LICENSE)
