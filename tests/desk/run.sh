#!/bin/bash
# Runs the tests that need a desktop, in a GNOME Shell without a screen.
#
# It has its own bus, its own folder and its own settings. No window ever opens in the session of
# whoever runs this, and only the desktop that was started here is ended.
#
# usage: tests/desk/run.sh [arguments for the test program]
set -euo pipefail
cd "$(dirname "$0")/../.."

for program in gnome-shell dbus-run-session; do
    if ! [ -x "/usr/bin/$program" ]; then
        echo "SKIPPED: $program is not installed, so nothing was tested on a desktop"
        exit 0
    fi
done

# Always the same selection, because cargo compiles much of it again for another one.
packages=(-p frt-shell -p frt -p frt-broker -p frt-net -p frt-launch -p frt-escape)
tests=(cargo test --locked --no-fail-fast "${packages[@]}" --bins --examples --test desk)
# Built before the desktop starts, so that it does not wait for the compiler.
"${tests[@]}" --no-run
# The line above makes only tests of the programs and examples, and not all of them.
cargo build --locked "${packages[@]}" --bins --examples

folder=$(mktemp -d "${TMPDIR:-/tmp}/frt-desk.XXXXXX")
mkdir -m 700 "$folder/run" "$folder/home"
desktop=
finish() {
    if [ -n "$desktop" ]; then
        # The whole group: the bus, the shell, and what they have started.
        kill -TERM -- "-$desktop" 2>/dev/null || true
        for _ in $(seq 50); do
            kill -0 -- "-$desktop" 2>/dev/null || break
            sleep 0.1
        done
        kill -KILL -- "-$desktop" 2>/dev/null || true
    fi
    # The portal mounts a folder there.
    fusermount3 -u "$folder/run/doc" 2>/dev/null || true
    rm -rf -- "$folder"
}
trap finish EXIT

own=(env -u DISPLAY -u WAYLAND_DISPLAY -u WAYLAND_SOCKET -u DBUS_SESSION_BUS_ADDRESS
    HOME="$folder/home" XDG_RUNTIME_DIR="$folder/run"
    XDG_CONFIG_HOME="$folder/home/.config" XDG_DATA_HOME="$folder/home/.local/share"
    XDG_CACHE_HOME="$folder/home/.cache" XDG_STATE_HOME="$folder/home/.local/state"
    GSETTINGS_BACKEND=memory XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=GNOME)
# shellcheck disable=SC2016
setsid "${own[@]}" /usr/bin/dbus-run-session -- bash -c '
    echo "$DBUS_SESSION_BUS_ADDRESS" > "$XDG_RUNTIME_DIR/bus-address"
    exec /usr/bin/gnome-shell --headless --unsafe-mode --no-x11 --wayland-display frt-desk \
        --virtual-monitor 1920x1080@60' > "$folder/log" 2>&1 &
desktop=$!

for _ in $(seq 300); do
    grep -q "GNOME Shell started" "$folder/log" 2>/dev/null && break
    if ! kill -0 "$desktop" 2>/dev/null; then
        cat "$folder/log"
        echo "the desktop has ended by itself"
        exit 1
    fi
    sleep 0.1
done
if ! grep -q "GNOME Shell started" "$folder/log"; then
    cat "$folder/log"
    echo "the desktop has not started within 30 s"
    exit 1
fi

# The cargo of the user, but the desktop from here.
FRT_TEST_DESKTOP="$folder/run/frt-desk" FRT_TEST_BUS="$(cat "$folder/run/bus-address")" \
    "${tests[@]}" -- --ignored --test-threads=1 "$@"
