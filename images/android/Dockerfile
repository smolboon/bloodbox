# syntax=docker/dockerfile:1
# Smortbox android template: extends smortbox:agent-browser with ADB, scrcpy,
# and `smortbox-android` to launch a native Android 14 container directly on
# the Firecracker guest Linux kernel (no nested virtualization required).
#
# Preserves all Firecracker guest requirements from smortbox:default -> agent-browser:
# /bin/sh, UID 1000 user `sandbox`, tini, iproute2, util-linux (setsid/mount/setpriv).
#
# Build for Docker:
#   deploy/build-image.sh android images/android
# Build for Firecracker (recommended >= 12 GB disk):
#   sudo DISK_MB=12288 deploy/build-image.sh android images/android "$agent" /var/lib/smortbox/images

FROM smortbox:agent-browser

USER root

ENV DEBIAN_FRONTEND=noninteractive

# Enable Debian `contrib` and `trixie-backports` so `scrcpy` resolves cleanly on Debian 13.
RUN if [ -f /etc/apt/sources.list.d/debian.sources ]; then \
      sed -i 's/^Components: main$/Components: main contrib/' /etc/apt/sources.list.d/debian.sources; \
    fi \
  && printf 'Types: deb\nURIs: http://deb.debian.org/debian\nSuites: trixie-backports\nComponents: main contrib\nSigned-By: /usr/share/keyrings/debian-archive-keyring.gpg\n' \
      > /etc/apt/sources.list.d/trixie-backports.sources \
  && apt-get update \
  && apt-get install -y --no-install-recommends android-tools-adb \
  && (apt-get install -y --no-install-recommends scrcpy \
      || apt-get install -y --no-install-recommends -t trixie-backports scrcpy) \
  && rm -rf /var/lib/apt/lists/* \
  && install -d -o 1000 -g 1000 /home/sandbox/.android

COPY --chmod=0755 <<'EOF' /usr/local/bin/smortbox-android
#!/usr/bin/env bash
# Launch and control an Android 14 container on the Firecracker guest kernel
# (no nested VM) via Docker/Redroid, ADB, and scrcpy.
set -euo pipefail

CONTAINER_NAME="${SMORTBOX_ANDROID_NAME:-smortbox-android}"
ANDROID_IMAGE="${SMORTBOX_ANDROID_IMAGE:-redroid/redroid:14.0.0-latest}"
ADB_PORT="${ANDROID_ADB_PORT:-5555}"
DATA_DIR="${SMORTBOX_ANDROID_DATA:-/tmp/smortbox-android-data}"
STATE_DIR="${SMORTBOX_ANDROID_STATE:-/tmp/smortbox-android}"
WIDTH="${ANDROID_WIDTH:-720}"
HEIGHT="${ANDROID_HEIGHT:-1280}"
DPI="${ANDROID_DPI:-320}"
BOOT_TIMEOUT="${ANDROID_BOOT_TIMEOUT:-180}"

usage() {
  cat <<'USAGE'
Usage: smortbox-android <command> [args...]

Commands:
  start [--image IMG] [--name NAME] [--adb-port PORT] [--timeout SEC]
        [--width W] [--height H] [--dpi DPI] [--data-dir DIR]
                                  Start Android 14 container on the guest kernel
                                  and wait for sys.boot_completed=1
  wait [--adb-port PORT] [--timeout SEC]
                                  Connect ADB and wait for sys.boot_completed=1
  stop [--name NAME]              Disconnect ADB and stop/remove container
  status                          Print container, ADB, and boot completion state
  mirror                          Display the Android screen on X11 via scrcpy
  screenshot [PATH]               Capture Android framebuffer via adb screencap
  shell [ARGS...]                 Run an adb shell command on the Android device

Environment:
  SMORTBOX_ANDROID_IMAGE          Default: redroid/redroid:14.0.0-latest
  SMORTBOX_ANDROID_NAME           Default: smortbox-android
  ANDROID_ADB_PORT                Default: 5555
  SMORTBOX_ANDROID_DATA           Persistent Android /data bind directory
  ANDROID_WIDTH / HEIGHT / DPI    Virtual display geometry (720x1280 @ 320dpi)
  ANDROID_BOOT_TIMEOUT            Seconds to wait for sys.boot_completed (default: 180)
USAGE
}

adb_serial() {
  printf '127.0.0.1:%s' "$ADB_PORT"
}

check_runtime() {
  if ! command -v docker >/dev/null 2>&1; then
    echo "smortbox-android: docker CLI not found" >&2
    exit 1
  fi
  if ! docker info >/dev/null 2>&1; then
    echo "smortbox-android: docker daemon is not reachable (start dockerd or attach a Docker socket)" >&2
    exit 1
  fi
  if [ ! -e /dev/binder ] && [ ! -d /dev/binderfs ]; then
    echo "smortbox-android: warning: /dev/binder and /dev/binderfs not detected on guest kernel; Android container requires CONFIG_ANDROID_BINDERFS=y" >&2
  fi
}

wait_boot_completed() {
  local serial
  serial="$(adb_serial)"
  local deadline=$(( $(date +%s) + BOOT_TIMEOUT ))

  adb start-server >/dev/null 2>&1 || true

  while [ "$(date +%s)" -lt "$deadline" ]; do
    adb connect "$serial" >/dev/null 2>&1 || true
    local boot_done
    boot_done="$(adb -s "$serial" shell getprop sys.boot_completed 2>/dev/null | tr -d '\r\n' || true)"
    if [ "$boot_done" = "1" ]; then
      printf 'ready serial=%s sys.boot_completed=1\n' "$serial"
      return 0
    fi
    sleep 1
  done

  echo "smortbox-android: timed out after ${BOOT_TIMEOUT}s waiting for sys.boot_completed=1 on ${serial}" >&2
  return 1
}

cmd_start() {
  while [ $# -gt 0 ]; do
    case "$1" in
      --image)    ANDROID_IMAGE="$2"; shift 2 ;;
      --name)     CONTAINER_NAME="$2"; shift 2 ;;
      --adb-port) ADB_PORT="$2"; shift 2 ;;
      --timeout)  BOOT_TIMEOUT="$2"; shift 2 ;;
      --width)    WIDTH="$2"; shift 2 ;;
      --height)   HEIGHT="$2"; shift 2 ;;
      --dpi)      DPI="$2"; shift 2 ;;
      --data-dir) DATA_DIR="$2"; shift 2 ;;
      *)
        echo "smortbox-android: unknown start option: $1" >&2
        exit 2
        ;;
    esac
  done

  check_runtime
  mkdir -p "$DATA_DIR" "$STATE_DIR"

  if docker ps --format '{{.Names}}' | grep -qx "$CONTAINER_NAME"; then
    echo "smortbox-android: container ${CONTAINER_NAME} already running; waiting for boot..." >&2
  else
    docker rm -f "$CONTAINER_NAME" >/dev/null 2>&1 || true
    docker run -d \
      --name "$CONTAINER_NAME" \
      --privileged \
      --memory-swappiness=0 \
      -v "${DATA_DIR}:/data" \
      -p "127.0.0.1:${ADB_PORT}:5555" \
      "$ANDROID_IMAGE" \
      androidboot.redroid_width="$WIDTH" \
      androidboot.redroid_height="$HEIGHT" \
      androidboot.redroid_dpi="$DPI" \
      androidboot.redroid_gpu_mode=guest \
      >/dev/null
  fi

  wait_boot_completed
}

cmd_wait() {
  while [ $# -gt 0 ]; do
    case "$1" in
      --adb-port) ADB_PORT="$2"; shift 2 ;;
      --timeout)  BOOT_TIMEOUT="$2"; shift 2 ;;
      *)
        echo "smortbox-android: unknown wait option: $1" >&2
        exit 2
        ;;
    esac
  done
  wait_boot_completed
}

cmd_stop() {
  while [ $# -gt 0 ]; do
    case "$1" in
      --name) CONTAINER_NAME="$2"; shift 2 ;;
      *)
        echo "smortbox-android: unknown stop option: $1" >&2
        exit 2
        ;;
    esac
  done

  if [ -f "$STATE_DIR/scrcpy.pid" ]; then
    kill "$(cat "$STATE_DIR/scrcpy.pid")" 2>/dev/null || true
    rm -f "$STATE_DIR/scrcpy.pid"
  fi
  adb disconnect "$(adb_serial)" >/dev/null 2>&1 || true
  if command -v docker >/dev/null 2>&1; then
    docker rm -f "$CONTAINER_NAME" >/dev/null 2>&1 || true
  fi
  echo "stopped"
}

cmd_status() {
  local serial
  serial="$(adb_serial)"
  local cstate="stopped"
  if command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1; then
    cstate="$(docker inspect -f '{{.State.Status}}' "$CONTAINER_NAME" 2>/dev/null || echo stopped)"
  fi
  local boot_done
  boot_done="$(adb -s "$serial" shell getprop sys.boot_completed 2>/dev/null | tr -d '\r\n' || echo 0)"
  printf 'container=%s state=%s serial=%s sys.boot_completed=%s\n' \
    "$CONTAINER_NAME" "$cstate" "$serial" "${boot_done:-0}"
}

cmd_mirror() {
  export DISPLAY="${SMORTBOX_DISPLAY:-${DISPLAY:-:99}}"
  if ! xdpyinfo -display "$DISPLAY" >/dev/null 2>&1; then
    smortbox-desktop start >/dev/null
  fi
  mkdir -p "$STATE_DIR"
  nohup scrcpy \
    -s "$(adb_serial)" \
    --no-audio \
    --stay-awake \
    --window-title "Smortbox Android 14" \
    >"$STATE_DIR/scrcpy.log" 2>&1 </dev/null &
  echo $! >"$STATE_DIR/scrcpy.pid"
  printf 'mirroring serial=%s display=%s pid=%s\n' "$(adb_serial)" "$DISPLAY" "$(cat "$STATE_DIR/scrcpy.pid")"
}

cmd_screenshot() {
  local out="${1:-/tmp/android-screenshot.png}"
  mkdir -p "$(dirname "$out")"
  adb -s "$(adb_serial)" exec-out screencap -p >"$out"
  printf '%s\n' "$out"
}

cmd_shell() {
  exec adb -s "$(adb_serial)" shell "$@"
}

cmd="${1:-}"
[ -n "$cmd" ] || { usage >&2; exit 2; }
shift

case "$cmd" in
  start)      cmd_start "$@" ;;
  wait)       cmd_wait "$@" ;;
  stop)       cmd_stop "$@" ;;
  status)     cmd_status "$@" ;;
  mirror)     cmd_mirror "$@" ;;
  screenshot) cmd_screenshot "$@" ;;
  shell)      cmd_shell "$@" ;;
  -h|--help|help) usage ;;
  *)
    echo "smortbox-android: unknown command: $cmd" >&2
    usage >&2
    exit 2
    ;;
esac
EOF

ENV ANDROID_ADB_PORT=5555 \
    SMORTBOX_ANDROID_IMAGE=redroid/redroid:14.0.0-latest \
    SMORTBOX_ANDROID_DATA=/data/android

EXPOSE 5555

USER sandbox
WORKDIR /work
