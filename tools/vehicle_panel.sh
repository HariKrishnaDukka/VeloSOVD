#!/usr/bin/env bash
# Open the vehicle panel window (manual signal and fault injection for the virtual vehicle).
# Start the stack first:  sudo tools/dev_stack.sh up
#
#   tools/vehicle_panel.sh        run the window (first run installs npm packages and builds)
#
# Needs: Rust, Node 22, the WebView libraries Studio already needs, and the Tauri CLI:
#   cargo install tauri-cli --version '^2' --locked
# Run it as your normal user (not with sudo): the control sockets belong to you.
set -euo pipefail
if [ "$(id -u)" -eq 0 ]; then
    echo "Run this as your normal user, not root." >&2
    exit 2
fi
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT/vehicle-panel"
[ -d node_modules ] || npm ci
cd src-tauri
exec cargo tauri dev
