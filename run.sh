#!/bin/sh
# Builds the desktop and starts the gateway.
set -eu
cd "$(dirname "$0")"
[ -d /opt/homebrew/opt/rustup/bin ] && PATH="/opt/homebrew/opt/rustup/bin:$PATH"
(cd crates/desktop && trunk build --release)
exec cargo run --release -p cssh-gateway
