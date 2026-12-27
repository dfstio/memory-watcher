#!/bin/sh
# Builds memory-watcher, installs it, and starts it now and at each login.
#
# All options are passed on to the program:
#   ./install.sh --under my-agent --notify
#
# Run it again to update the program or to change the options.

set -eu
cd "$(dirname "$0")"

label=memory-watcher
program="${CARGO_HOME:-$HOME/.cargo}/bin/memory-watcher"
agents="$HOME/Library/LaunchAgents"
plist="$agents/$label.plist"
log="$HOME/Library/Logs/$label.log"
domain="gui/$(id -u)"

for argument in "$@"; do
    case "$argument" in
    --once | --help | -h | --version | -V)
        echo "$argument only prints something, so it cannot be installed." >&2
        exit 2
        ;;
    esac
done

cargo install --path . --locked --force

# Refuses wrong options before the login item is changed.
"$program" --once "$@" >/dev/null

mkdir -p "$agents" "$(dirname "$log")"
new=$(mktemp)
trap 'rm -f "$new"' EXIT
plutil -create xml1 "$new"
plutil -insert Label -string "$label" "$new"
plutil -insert ProgramArguments -array "$new"
for argument in "$program" "$@"; do
    plutil -insert ProgramArguments -string "$argument" -append "$new"
done
plutil -insert RunAtLoad -bool true "$new"
plutil -insert KeepAlive -bool true "$new"
# Without this, the system may delay the checks when it is busy.
plutil -insert ProcessType -string Interactive "$new"
plutil -insert StandardOutPath -string "$log" "$new"
plutil -insert StandardErrorPath -string "$log" "$new"
plutil -lint -s "$new"
cp "$new" "$plist"
chmod 644 "$plist"

launchctl bootout "$domain/$label" 2>/dev/null || true
# The old one may need a moment to end.
tries=0
until launchctl bootstrap "$domain" "$plist" 2>/dev/null; do
    tries=$((tries + 1))
    if [ "$tries" -ge 10 ]; then
        echo "Could not start $label. Try: launchctl bootstrap $domain '$plist'" >&2
        exit 1
    fi
    sleep 1
done

echo "Started. Log: $log"
