#!/usr/bin/env bash
# medusa.sh — PseudoMedusa PC daemon controller
#
# Usage:
#   ./medusa.sh start       # Start lightpanda + gateway in background
#   ./medusa.sh stop        # Stop all PseudoMedusa processes
#   ./medusa.sh status      # Show running processes + /health
#   ./medusa.sh bench       # Quick RSS + latency smoke test
#   ./medusa.sh run <cap>   # Run a capability via curl (e.g., "run search.web q=test")
#
# Designed for PC-first deployment (Linux systemd --user). Adapt the service
# unit for macOS (launchd) or Windows (scheduled task) as needed.
set -euo pipefail

GATEWAY_BIN="./target/release/pseudomedusa-gateway"
LIGHTPANDA_BIN="${LIGHTPANDA_BIN:-lightpanda}"
PORT="${PSEUDOMEDUSA_ADDR:-127.0.0.1:8080}"
HTTP_PORT="${PORT#*:}"
PID_DIR="${HOME}/.local/state/pseudomedusa"
LIGHTPANDA_PID_FILE="${PID_DIR}/lightpanda.pid"
GATEWAY_PID_FILE="${PID_DIR}/gateway.pid"
LOG_DIR="${HOME}/.local/log/pseudomedusa"

mkdir -p "${PID_DIR}" "${LOG_DIR}"

is_running() {
    local pid_file="$1"
    [[ -f "${pid_file}" ]] && kill -0 "$(cat "${pid_file}")" 2>/dev/null
}

cmd_start() {
    if is_running "${GATEWAY_PID_FILE}"; then
        echo "PseudoMedusa gateway already running (PID $(cat "${GATEWAY_PID_FILE}"))"
        return 0
    fi

    echo "[medusa] Starting Lightpanda on :9222…"
    nohup "${LIGHTPANDA_BIN}" serve --port 9222 \
        > "${LOG_DIR}/lightpanda.log" 2>&1 &
    echo $! > "${LIGHTPANDA_PID_FILE}"

    # Wait for Lightpanda CDP endpoint
    for i in $(seq 1 30); do
        if curl -s http://127.0.0.1:9222/json/version >/dev/null 2>&1; then
            echo "[medusa] Lightpanda ready"
            break
        fi
        sleep 0.5
    done

    echo "[medusa] Starting PseudoMedusa gateway on ${PORT}…"
    nohup PSEUDOMEDUSA_ADDR="${PORT}" \
        PSEUDOMEDUSA_MAX_CDP=8 \
        PSEUDOMEDUSA_MAX_CLI=16 \
        "${GATEWAY_BIN}" \
        > "${LOG_DIR}/gateway.log" 2>&1 &
    echo $! > "${GATEWAY_PID_FILE}"

    for i in $(seq 1 30); do
        if curl -s "http://${PORT}/health" >/dev/null 2>&1; then
            echo "[medusa] PseudoMedusa gateway ready at http://${PORT}"
            echo "[medusa] Storefront: http://${PORT}/"
            echo "[medusa] Metrics:    http://${PORT}/metrics"
            return 0
        fi
        sleep 0.5
    done

    echo "[medusa] ERROR: Gateway did not become healthy. Check ${LOG_DIR}/gateway.log"
    return 1
}

cmd_stop() {
    if is_running "${GATEWAY_PID_FILE}"; then
        kill "$(cat "${GATEWAY_PID_FILE}")" 2>/dev/null || true
        rm -f "${GATEWAY_PID_FILE}"
        echo "[medusa] Gateway stopped"
    else
        echo "[medusa] Gateway not running"
    fi

    if is_running "${LIGHTPANDA_PID_FILE}"; then
        kill "$(cat "${LIGHTPANDA_PID_FILE}")" 2>/dev/null || true
        rm -f "${LIGHTPANDA_PID_FILE}"
        echo "[medusa] Lightpanda stopped"
    else
        echo "[medusa] Lightpanda not running"
    fi
}

cmd_status() {
    echo "=== PseudoMedusa Status ==="
    if is_running "${GATEWAY_PID_FILE}"; then
        echo "Gateway:   running (PID $(cat "${GATEWAY_PID_FILE}"))"
        curl -s "http://${PORT}/health" 2>/dev/null | python3 -m json.tool 2>/dev/null || true
    else
        echo "Gateway:   stopped"
    fi

    if is_running "${LIGHTPANDA_PID_FILE}"; then
        echo "Lightpanda: running (PID $(cat "${LIGHTPANDA_PID_FILE}"))"
        curl -s http://127.0.0.1:9222/json/version 2>/dev/null | python3 -m json.tool 2>/dev/null || true
    else
        echo "Lightpanda: stopped"
    fi
}

cmd_bench() {
    echo "=== PseudoMedusa Benchmark ==="
    if ! is_running "${GATEWAY_PID_FILE}"; then
        echo "Gateway not running. Run: $0 start"
        return 1
    fi

    echo "--- /health ---"
    curl -s "http://${PORT}/health"
    echo

    echo "--- /metrics (RSS) ---"
    curl -s "http://${PORT}/metrics" | python3 -m json.tool 2>/dev/null || curl -s "http://${PORT}/metrics"
    echo

    echo "--- /manifests ---"
    curl -s "http://${PORT}/manifests" | python3 -c "
import json,sys
d=json.load(sys.stdin)
print(f'{len(d[\"providers\"])} providers registered')
" 2>/dev/null || true

    echo "--- RSS check ---"
    if is_running "${GATEWAY_PID_FILE}"; then
        local gw_pid; gw_pid=$(cat "${GATEWAY_PID_FILE}")
        local rss; rss=$(ps -o rss= -p "${gw_pid}" 2>/dev/null | awk '{$1=$1/1024; printf "%.1f MB", $1}')
        echo "Gateway RSS: ${rss}"
    fi
    if is_running "${LIGHTPANDA_PID_FILE}"; then
        local lp_pid; lp_pid=$(cat "${LIGHTPANDA_PID_FILE}")
        local rss; rss=$(ps -o rss= -p "${lp_pid}" 2>/dev/null | awk '{$1=$1/1024; printf "%.1f MB", $1}')
        echo "Lightpanda RSS: ${rss}"
    fi
}

cmd_run() {
    local cap="$1"
    shift
    local query="${*:-}"

    if ! is_running "${GATEWAY_PID_FILE}"; then
        echo "Gateway not running. Run: $0 start"
        return 1
    fi

    if [[ -z "${cap}" ]]; then
        echo "Usage: $0 run <capability> [query]"
        echo "Example: $0 run search.web q=rust"
        return 1
    fi

    # Build query string from remaining args
    local qs=""
    for arg in "$@"; do
        if [[ -n "${qs}" ]]; then qs="${qs}&"; fi
        qs="${qs}${arg}"
    done

    local url="http://${PORT}/run/${cap}"
    if [[ -n "${qs}" ]]; then
        url="${url}?${qs}"
    fi

    curl -s -X POST "${url}" -H "Content-Type: application/json" -d '{}' | python3 -m json.tool 2>/dev/null || curl -s -X POST "${url}"
}

cmd_install_service() {
    local service_dir="${HOME}/.config/systemd/user"
    mkdir -p "${service_dir}"

    cat > "${service_dir}/pseudomedusa.service" <<EOF
[Unit]
Description=PseudoMedusa Micro-Kernel Gateway
After=network.target

[Service]
Type=simple
ExecStart=${PWD}/target/release/pseudomedusa-gateway
Environment=PSEUDOMEDUSA_ADDR=127.0.0.1:8080
Environment=PSEUDOMEDUSA_MAX_CDP=8
Environment=PSEUDOMEDUSA_MAX_CLI=16
WorkingDirectory=${PWD}
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
EOF

    echo "[medusa] systemd user service installed at ${service_dir}/pseudomedusa.service"
    echo "[medusa] Enable with: systemctl --user enable --now pseudomedusa.service"
}

case "${1:-}" in
    start)   cmd_start ;;
    stop)    cmd_stop ;;
    status)  cmd_status ;;
    bench)   cmd_bench ;;
    run)     cmd_run "${@:2}" ;;
    install) cmd_install_service ;;
    *)
        echo "Usage: $0 {start|stop|status|bench|run <cap>|install}"
        echo ""
        echo "  start   - Launch lightpanda + gateway daemon"
        echo "  stop    - Stop all PseudoMedusa processes"
        echo "  status  - Show process + health status"
        echo "  bench   - Smoke test /metrics and RSS"
        echo "  run     - POST to /run/{capability} (e.g., run search.web q=test)"
        echo "  install - Install systemd --user service"
        exit 1
        ;;
esac
