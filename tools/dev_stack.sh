#!/usr/bin/env bash
# One command for the local live-test stack: the SOVD network, both zonal ECUs, central,
# auth-service and the Studio tunnels. Replaces the long start/stop blocks.
#
#   tools/dev_stack.sh up       start everything (safe to repeat; running parts are kept)
#   tools/dev_stack.sh status   show what runs
#   tools/dev_stack.sh front    restart only the FRONT ECU (its simulated fault comes back)
#   tools/dev_stack.sh down     stop everything and remove the network
#
# The ECUs also open a control socket (SDV_CONTROL_SOCKET, $RUN/front.ctl and rear.ctl). Use:
#   target/debug/ecu-ctl --zone front list
#   target/debug/ecu-ctl --zone front signal list ECM
#   target/debug/ecu-ctl --zone front signal set ECM coolant-temp 105.5
#   target/debug/ecu-ctl --zone front speed ECM 80
#   target/debug/ecu-ctl --zone front fault set ECM P0171 0x2F
#   target/debug/ecu-ctl --zone front fault clear ECM [P0171]
#
# Needs: cargo build --workspace done, pki/dev and auth/users.toml present (from M1).
# Asks for your sudo password once, then runs everything as root.
set -euo pipefail

# Run as root from here on: ONE sudo for the whole script. Background sudo calls inside a
# script left the terminal in raw mode (new lines no longer returned to the left edge).
if [ "$(id -u)" -ne 0 ]; then
    exec sudo --preserve-env=DEV_STACK_RUN "$0" "$@"
fi

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
P="$ROOT/pki/dev"
T="$ROOT/platform/config/vehicle-topology.toml"
BIN="$ROOT/target/debug"
RUN="${DEV_STACK_RUN:-/tmp/velosovd-m2-live}"
mkdir -p "$RUN"

alive() { [ -f "$RUN/$1.pid" ] && kill -0 "$(cat "$RUN/$1.pid")" 2>/dev/null; }

# svc <name> <namespace> VAR=value ... <binary>: run one process inside a network namespace.
svc() {
    local n=$1 ns=$2
    shift 2
    # setsid: the process has no controlling terminal, so it can never touch yours.
    setsid sh -c 'pf=$1; ns=$2; shift 2; echo $$ > "$pf"; exec ip netns exec "$ns" env "$@"' \
        sh "$RUN/$n.pid" "$ns" "$@" >"$RUN/$n.log" 2>&1 </dev/null &
    sleep 1
    echo "$n started (pid $(cat "$RUN/$n.pid"))"
}

start_front() {
    alive front && { echo "front already running"; return; }
    svc front sdv-front-ns SDV_ZONE=FRONT SDV_TOPOLOGY="$T" SDV_TLS_CLIENT_CA_CERT="$P/client-ca/ca.crt" \
        SDV_TLS_CERT="$P/zones/front/front-server.crt" SDV_TLS_KEY="$P/zones/front/front-server.key" \
        SDV_ECU_SIGNALS="$ROOT/platform/config/ecu-signals.toml" \
        SDV_CONTROL_SOCKET="$RUN/front.ctl" "$BIN/virtual-ecu"
    own_ctl front
}
start_rear() {
    alive rear && { echo "rear already running"; return; }
    svc rear sdv-rear-ns SDV_ZONE=REAR SDV_TOPOLOGY="$T" SDV_TLS_CLIENT_CA_CERT="$P/client-ca/ca.crt" \
        SDV_TLS_CERT="$P/zones/rear/rear-server.crt" SDV_TLS_KEY="$P/zones/rear/rear-server.key" \
        SDV_ECU_SIGNALS="$ROOT/platform/config/ecu-signals.toml" \
        SDV_CONTROL_SOCKET="$RUN/rear.ctl" "$BIN/virtual-ecu"
    own_ctl rear
}
start_central() {
    alive central && { echo "central already running"; return; }
    svc central sdv-central-ns SDV_TOPOLOGY="$T" SDV_DIAGNOSTIC_DATA="$ROOT/platform/config/diagnostic-data.toml" \
        SDV_TLS_CLIENT_CA_CERT="$P/client-ca/ca.crt" \
        SDV_TLS_SERVER_CERT="$P/central/central-server.crt" SDV_TLS_SERVER_KEY="$P/central/central-server.key" \
        SDV_TLS_SERVER_CA_CERT="$P/server-ca/ca.crt" SDV_TLS_CLIENT_CERT="$P/central/central-client.crt" \
        SDV_TLS_CLIENT_KEY="$P/central/central-client.key" SDV_TOKEN_PUBLIC_KEY="$P/auth/token-signing.pub" \
        "$BIN/sovd-server"
}
start_auth() {
    alive auth && { echo "auth already running"; return; }
    svc auth sdv-central-ns SDV_USERS="$ROOT/auth/users.toml" SDV_AUTH_BIND=0.0.0.0:8020 \
        SDV_TOKEN_SIGNING_KEY="$P/auth/token-signing.key" SDV_AUTH_LOG="$RUN/auth-events.jsonl" \
        SDV_TLS_CLIENT_CA_CERT="$P/client-ca/ca.crt" SDV_TLS_SERVER_CERT="$P/central/central-server.crt" \
        SDV_TLS_SERVER_KEY="$P/central/central-server.key" "$BIN/auth-service"
}

# own_ctl <name>: the ECU runs as root; hand its control socket (mode 0600) to the user who
# ran sudo, so that ecu-ctl can be used without sudo.
own_ctl() {
    [ -n "${SUDO_UID:-}" ] || return 0
    for _ in $(seq 1 10); do
        if [ -S "$RUN/$1.ctl" ]; then
            chown "$SUDO_UID:${SUDO_GID:-$SUDO_UID}" "$RUN/$1.ctl"
            return 0
        fi
        sleep 0.3
    done
    echo "warning: control socket $RUN/$1.ctl did not appear" >&2
}

stop_one() {
    if alive "$1"; then kill "$(cat "$RUN/$1.pid")" 2>/dev/null || true; fi
    rm -f "$RUN/$1.pid" "$RUN/$1.ctl"
}

case "${1:-}" in
up)
    for b in sovd-server virtual-ecu auth-service; do
        [ -x "$BIN/$b" ] || { echo "missing $BIN/$b - run: cargo build --workspace" >&2; exit 2; }
    done
    ip netns list | grep -q sdv-central-ns || "$ROOT/tools/setup_sovd_network.sh" up >/dev/null
    start_front; start_rear; start_central; start_auth
    for _ in $(seq 1 15); do
        ip netns exec sdv-central-ns ss -ltn 2>/dev/null | grep -q ':8010 ' &&
            ip netns exec sdv-central-ns ss -ltn 2>/dev/null | grep -q ':8020 ' && break
        sleep 1
    done
    ip netns exec sdv-central-ns ss -ltn | grep -E ':8010 |:8020 ' \
        || { echo "central or auth-service did not start; see $RUN/central.log and $RUN/auth.log" >&2; exit 1; }
    "$ROOT/tools/studio_tunnels.sh" up
    "$ROOT/tools/studio_tunnels.sh" status
    echo "stack ready. Next: cd sovd-studio && cargo tauri dev"
    ;;
status)
    ip netns list | grep sdv- || echo "no sdv namespaces"
    for n in front rear central auth; do
        if alive "$n"; then echo "$n: running"; else echo "$n: stopped"; fi
    done
    "$ROOT/tools/studio_tunnels.sh" status
    ;;
front)
    stop_one front
    sleep 1
    start_front
    ;;
down)
    "$ROOT/tools/studio_tunnels.sh" down || true
    for n in auth central rear front; do stop_one "$n"; done
    sleep 2
    "$ROOT/tools/setup_sovd_network.sh" down || true
    echo "stack stopped"
    ;;
*)
    sed -n 2,11p "${BASH_SOURCE[0]}"
    exit 2
    ;;
esac
