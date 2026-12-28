# syntax=docker/dockerfile:1
# Smortbox blood-browser template: ultra-light headless Blood Browser (~26 MB binary)
# with zero Chromium, zero Xvfb/X11, and zero Playwright dependencies on top of smortbox:default.
#
# Preserves all Firecracker guest requirements from smortbox:default:
# /bin/sh, UID 1000 user `sandbox`, tini, iproute2, util-linux (setsid/mount/setpriv).
#
# Build for Docker:
#   deploy/build-image.sh blood-browser images/blood-browser
# Build for Firecracker:
#   sudo deploy/build-image.sh blood-browser images/blood-browser "$agent" /var/lib/smortbox/images

FROM smortbox:default

USER root

ARG TARGETARCH
ARG BLOOD_BROWSER_VERSION=v0.1.1

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update \
  && apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
    fonts-dejavu-core \
    fonts-liberation \
    fonts-noto-color-emoji \
  && rm -rf /var/lib/apt/lists/*

# Install Blood Browser from official multi-arch release with strict SHA-256 verification.
RUN set -eux; \
  arch="${TARGETARCH:-$(dpkg --print-architecture)}"; \
  case "${arch}" in \
    amd64) asset="blood-browser-linux-x64.gz" ;; \
    arm64) asset="blood-browser-linux-arm64.gz" ;; \
    *) echo "Unsupported architecture: ${arch}" >&2; exit 1 ;; \
  esac; \
  base_url="https://github.com/context-dot-dev/blood-browser/releases/download/${BLOOD_BROWSER_VERSION}"; \
  tmp="$(mktemp -d)"; \
  trap 'rm -rf "${tmp}"' EXIT; \
  curl -fsSL "${base_url}/${asset}" -o "${tmp}/${asset}"; \
  curl -fsSL "${base_url}/SHA256SUMS" -o "${tmp}/SHA256SUMS"; \
  cd "${tmp}"; \
  awk -v f="${asset}" '$2 == f || $2 == "*"f || $2 == "./"f { print $1 "  " f }' SHA256SUMS > SHA256SUMS.target; \
  test -s SHA256SUMS.target; \
  sha256sum -c SHA256SUMS.target; \
  gzip -dc "${asset}" > /usr/local/bin/blood-browser; \
  chmod 0755 /usr/local/bin/blood-browser

COPY --chmod=0755 <<'EOF' /usr/local/bin/smortbox-browser
#!/usr/bin/env bash
# Supervisor for headless Blood Browser (HTTP, MCP, CDP) inside a Smortbox sandbox.
# All listeners bind exclusively to loopback 127.0.0.1 and require a local bearer token.
set -euo pipefail

STATE_DIR="${SMORTBOX_BROWSER_DIR:-/tmp/smortbox-browser}"
TOKEN_FILE="${STATE_DIR}/token"
HTTP_PORT="${SMORTBOX_BROWSER_HTTP_PORT:-9222}"
MCP_PORT="${SMORTBOX_BROWSER_MCP_PORT:-9223}"
CDP_PORT="${SMORTBOX_BROWSER_CDP_PORT:-9224}"
PROXY_PORT="${SMORTBOX_PROXY_PORT:-3128}"
BINARY="${BLOOD_BROWSER_BIN:-/usr/local/bin/blood-browser}"

usage() {
  cat <<'USAGE'
Usage: smortbox-browser <command> [args...]

Commands:
  start [--modes http,mcp,cdp] [--workers N]
                                  Start Blood Browser loopback server(s)
  stop                            Gracefully stop all managed Blood Browser processes
  status                          Print JSON status (running, version, ports, modes)
  token                           Print the local loopback bearer token
USAGE
}

is_running() {
  local pidfile="${STATE_DIR}/$1.pid"
  [ -f "$pidfile" ] || return 1
  local pid
  pid="$(cat "$pidfile" 2>/dev/null || true)"
  [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null
}

stop_proc() {
  local name="$1"
  local pidfile="${STATE_DIR}/${name}.pid"
  if [ -f "$pidfile" ]; then
    local pid
    pid="$(cat "$pidfile" 2>/dev/null || true)"
    if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
      kill -TERM "$pid" 2>/dev/null || true
      for _ in $(seq 1 30); do
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.1
      done
      kill -KILL "$pid" 2>/dev/null || true
    fi
    rm -f "$pidfile"
  fi
}

ensure_token() {
  mkdir -p "$STATE_DIR"
  chmod 0700 "$STATE_DIR"
  if [ ! -s "$TOKEN_FILE" ]; then
    local tok
    tok="$(od -An -tx1 -N32 /dev/urandom | tr -d ' \n')"
    (
      umask 077
      printf '%s\n' "$tok" >"$TOKEN_FILE"
    )
  fi
  chmod 0600 "$TOKEN_FILE"
}

detect_outbound_proxy() {
  if (exec 3<>"/dev/tcp/127.0.0.1/${PROXY_PORT}") 2>/dev/null; then
    exec 3>&- 2>/dev/null || true
    local proxy_url="http://127.0.0.1:${PROXY_PORT}"
    export HTTP_PROXY="${HTTP_PROXY:-$proxy_url}"
    export HTTPS_PROXY="${HTTPS_PROXY:-$proxy_url}"
    export http_proxy="${http_proxy:-$proxy_url}"
    export https_proxy="${https_proxy:-$proxy_url}"
    export NO_PROXY="${NO_PROXY:-localhost,127.0.0.1,::1}"
    export no_proxy="${no_proxy:-localhost,127.0.0.1,::1}"
  fi
}

json_escape() {
  local s="$1"
  s="${s//\\/\\\\}"
  s="${s//\"/\\\"}"
  s="${s//$'\n'/ }"
  s="${s//$'\r'/}"
  printf '%s' "$s"
}

browser_version() {
  local ver=""
  if [ -x "$BINARY" ]; then
    ver="$("$BINARY" --version 2>/dev/null | head -n 1 || true)"
  fi
  if [ -z "$ver" ]; then
    ver="${BLOOD_BROWSER_VERSION:-unknown}"
  fi
  printf '%s' "$ver"
}

wait_for_port() {
  local port="$1"
  local pidfile="$2"
  for _ in $(seq 1 50); do
    if (exec 3<>"/dev/tcp/127.0.0.1/${port}") 2>/dev/null; then
      exec 3>&- 2>/dev/null || true
      return 0
    fi
    if [ -f "$pidfile" ]; then
      local pid
      pid="$(cat "$pidfile" 2>/dev/null || true)"
      if [ -n "$pid" ] && ! kill -0 "$pid" 2>/dev/null; then
        return 1
      fi
    fi
    sleep 0.1
  done
  return 0
}

print_status() {
  local running="false"
  local modes_json=""
  local m
  for m in http mcp cdp; do
    if is_running "$m"; then
      running="true"
      if [ -n "$modes_json" ]; then
        modes_json="${modes_json},"
      fi
      modes_json="${modes_json}\"${m}\""
    fi
  done
  local ver
  ver="$(json_escape "$(browser_version)")"
  printf '{"engine":"blood-browser","running":%s,"version":"%s","http_port":%s,"mcp_port":%s,"cdp_port":%s,"modes":[%s]}\n' \
    "$running" "$ver" "$HTTP_PORT" "$MCP_PORT" "$CDP_PORT" "$modes_json"
}

cmd_start() {
  local modes_csv="http"
  local workers=""
  while [ $# -gt 0 ]; do
    case "$1" in
      --modes)
        if [ $# -lt 2 ]; then
          echo "smortbox-browser: --modes requires an argument" >&2
          exit 2
        fi
        modes_csv="$2"
        shift 2
        ;;
      --modes=*)
        modes_csv="${1#*=}"
        shift
        ;;
      --workers)
        if [ $# -lt 2 ]; then
          echo "smortbox-browser: --workers requires an argument" >&2
          exit 2
        fi
        workers="$2"
        shift 2
        ;;
      --workers=*)
        workers="${1#*=}"
        shift
        ;;
      *)
        echo "smortbox-browser: unknown start option: $1" >&2
        exit 2
        ;;
    esac
  done

  if [ -n "$workers" ] && ! [[ "$workers" =~ ^[1-9][0-9]*$ ]]; then
    echo "smortbox-browser: --workers must be a positive integer" >&2
    exit 2
  fi

  if [ ! -x "$BINARY" ]; then
    echo "smortbox-browser: binary not found at ${BINARY}" >&2
    exit 1
  fi

  ensure_token
  detect_outbound_proxy

  local -a modes_arr=()
  IFS=',' read -r -a modes_arr <<<"$modes_csv"
  if [ "${#modes_arr[@]}" -eq 0 ]; then
    modes_arr=("http")
  fi

  local -a extra_args=()
  if [ -n "$workers" ]; then
    extra_args+=(--workers "$workers")
  fi

  local mode
  for mode in "${modes_arr[@]}"; do
    case "$mode" in
      http)
        if ! is_running http; then
          nohup "$BINARY" serve \
            --host 127.0.0.1 \
            --port "$HTTP_PORT" \
            --token-file "$TOKEN_FILE" \
            "${extra_args[@]}" \
            >"${STATE_DIR}/http.log" 2>&1 </dev/null &
          echo $! >"${STATE_DIR}/http.pid"
          wait_for_port "$HTTP_PORT" "${STATE_DIR}/http.pid" || true
        fi
        ;;
      mcp)
        if ! is_running mcp; then
          nohup "$BINARY" serve \
            --mcp \
            --host 127.0.0.1 \
            --port "$MCP_PORT" \
            --token-file "$TOKEN_FILE" \
            "${extra_args[@]}" \
            >"${STATE_DIR}/mcp.log" 2>&1 </dev/null &
          echo $! >"${STATE_DIR}/mcp.pid"
        fi
        ;;
      cdp)
        if ! is_running cdp; then
          nohup "$BINARY" serve \
            --cdp \
            --host 127.0.0.1 \
            --port "$CDP_PORT" \
            --token-file "$TOKEN_FILE" \
            "${extra_args[@]}" \
            >"${STATE_DIR}/cdp.log" 2>&1 </dev/null &
          echo $! >"${STATE_DIR}/cdp.pid"
        fi
        ;;
      "")
        ;;
      *)
        echo "smortbox-browser: unsupported mode '${mode}' (expected http, mcp, cdp)" >&2
        exit 2
        ;;
    esac
  done

  print_status
}

cmd_stop() {
  stop_proc http
  stop_proc mcp
  stop_proc cdp
  rm -rf "$STATE_DIR"
  print_status
}

cmd_token() {
  if [ ! -r "$TOKEN_FILE" ] || [ ! -s "$TOKEN_FILE" ]; then
    echo "smortbox-browser: bearer token not initialized; run 'smortbox-browser start' first" >&2
    exit 1
  fi
  cat "$TOKEN_FILE"
}

cmd="${1:-}"
[ -n "$cmd" ] || { usage >&2; exit 2; }
shift

case "$cmd" in
  start)  cmd_start "$@" ;;
  stop)   cmd_stop "$@" ;;
  status) print_status ;;
  token)  cmd_token ;;
  -h|--help|help) usage ;;
  *)
    echo "smortbox-browser: unknown command: $cmd" >&2
    usage >&2
    exit 2
    ;;
esac
EOF

ENV BLOOD_BROWSER_VERSION=${BLOOD_BROWSER_VERSION} \
    SMORTBOX_BROWSER_HTTP_PORT=9222 \
    SMORTBOX_BROWSER_MCP_PORT=9223 \
    SMORTBOX_BROWSER_CDP_PORT=9224 \
    PATH=/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

EXPOSE 9222 9223 9224

USER sandbox
WORKDIR /work
