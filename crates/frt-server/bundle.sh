#!/bin/sh
# Builds the download: one archive with the program, its service, settings, container file and both pages.
# Usage: crates/frt-server/bundle.sh [folder for the archive]
set -eu
cd "$(dirname "$0")/../.."
out=${1:-target}
name=frt-server-$(uname -m)
build=${CARGO_TARGET_DIR:-target}

cargo build --locked --release -p frt-server --bin frt-server

dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
mkdir -p "$dir/$name" "$out"
install -m 0755 "$build/release/frt-server" "$dir/$name/frt-server"
install -m 0644 crates/frt-server/server.service "$dir/$name/frt-server.service"
install -m 0644 crates/frt-server/frt-server.conf crates/frt-server/Containerfile "$dir/$name/"
install -m 0644 docs/server.md docs/server_privacy.md "$dir/$name/"
tar -C "$dir" --owner=0 --group=0 -czf "$out/$name.tar.gz" "$name"
echo "$out/$name.tar.gz"
