#!/usr/bin/env bash
# Studio GUI test runner (Selenium + tauri-driver). Run from anywhere, no sudo.
#
#   tools/studio_e2e.sh              run the GUI test (builds the app if it is missing)
#   tools/studio_e2e.sh --build      rebuild the app first
#   HEADLESS=1 tools/studio_e2e.sh   no visible window (needs xvfb)
#
# Before it: network, ECUs, central, auth-service and tools/studio_tunnels.sh up must be
# running. The test logs in as STUDIO_E2E_USER (default hari); the password is asked
# silently, or taken from STUDIO_E2E_PASSWORD. Screenshots and the result go to
# /tmp/studio-e2e/<timestamp>/.
#
# One-time setup:
#   cargo install tauri-driver --locked --version =2.1.0
#   sudo apt install webkit2gtk-driver python3-venv          (xvfb too for HEADLESS=1)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
E2E="$ROOT/tests/studio-e2e"
APP="$ROOT/sovd-studio/src-tauri/target/debug/velosovd-studio"
OUT="${STUDIO_E2E_OUT:-/tmp/studio-e2e/$(date +%Y%m%d-%H%M%S)}"

need() { command -v "$1" >/dev/null 2>&1 || { echo "MISSING: $1  ->  $2" >&2; exit 2; }; }
need tauri-driver "cargo install tauri-driver --locked --version =2.1.0"
need WebKitWebDriver "sudo apt install webkit2gtk-driver"
need python3 "sudo apt install python3 python3-venv"
need cargo "install Rust"
[ "${HEADLESS:-0}" = 1 ] && need xvfb-run "sudo apt install xvfb"

for port in 18010 18020; do
    ss -ltn | grep -q "127.0.0.1:$port " \
        || { echo "NOT READY: tunnel 127.0.0.1:$port is down (start the stack, then tools/studio_tunnels.sh up)" >&2; exit 2; }
done

# Debug build with the web files embedded (no dev server, no bundle).
if [ "${1:-}" = "--build" ] || [ ! -x "$APP" ]; then
    echo "[e2e] building Studio (first time takes several minutes)"
    (cd "$ROOT/sovd-studio" && npm ci && cargo tauri build --debug --no-bundle)
fi
[ -x "$APP" ] || { echo "app binary not found: $APP" >&2; exit 2; }

# Python environment inside the test folder (ignored by git).
if [ ! -x "$E2E/.venv/bin/python" ]; then
    python3 -m venv "$E2E/.venv"
fi
"$E2E/.venv/bin/pip" install -q --disable-pip-version-check -r "$E2E/requirements.txt"

if [ -z "${STUDIO_E2E_PASSWORD:-}" ]; then
    read -rs -p "password for ${STUDIO_E2E_USER:-hari}: " STUDIO_E2E_PASSWORD
    echo
fi

mkdir -p "$OUT"
export STUDIO_E2E_APP="$APP" STUDIO_E2E_OUT="$OUT" STUDIO_E2E_PASSWORD
export SDV_STUDIO_CONFIG="${SDV_STUDIO_CONFIG:-$ROOT/platform/config/studio.toml}"

DRIVER=(tauri-driver)
[ "${HEADLESS:-0}" = 1 ] && DRIVER=(xvfb-run -a tauri-driver)
cd "$ROOT"
"${DRIVER[@]}" >"$OUT/tauri-driver.log" 2>&1 &
DPID=$!
trap 'kill "$DPID" 2>/dev/null || true; pkill -P "$DPID" 2>/dev/null || true' EXIT

for _ in $(seq 1 30); do
    (exec 3<>/dev/tcp/127.0.0.1/4444) 2>/dev/null && break
    sleep 1
done
(exec 3<>/dev/tcp/127.0.0.1/4444) 2>/dev/null \
    || { echo "tauri-driver did not start, see $OUT/tauri-driver.log" >&2; exit 2; }

set +e
(cd "$E2E" && "$E2E/.venv/bin/python" -m unittest -v test_studio_gui) 2>&1 | tee "$OUT/result.txt"
RC=${PIPESTATUS[0]}
set -e
echo "[e2e] exit=$RC  screenshots and result: $OUT"
exit "$RC"
