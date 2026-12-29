#!/usr/bin/env bash
# Installs smortbox with the Firecracker backend on Debian or Ubuntu. Safe to run again to upgrade.
#
#   cd rust && cargo build --release -p smortbox
#   rustup target add "$(uname -m)-unknown-linux-musl"
#   cargo build --release -p smortbox-agent --target "$(uname -m)-unknown-linux-musl"
#   sudo ../deploy/install.sh [--with-blood-browser]
set -euo pipefail

install_blood_browser=${SMORTBOX_INSTALL_BLOOD_BROWSER:-0}
while [ $# -gt 0 ]; do
  case "$1" in
    --with-blood-browser)
      install_blood_browser=1
      shift
      ;;
    -h|--help)
      cat <<'USAGE'
Usage: sudo deploy/install.sh [--with-blood-browser]

Options:
  --with-blood-browser   Also install the official blood-browser binary (v0.1.12),
                         write SMORTBOX_BLOOD_BROWSER_TOKEN into /etc/smortbox/smortbox.env,
                         and enable smortbox-blood-browser.service on 127.0.0.1:9223.
                         (Equivalent to SMORTBOX_INSTALL_BLOOD_BROWSER=1.)
USAGE
      exit 0
      ;;
    *)
      echo "install: unknown option: $1" >&2
      exit 2
      ;;
  esac
done

firecracker_version=v1.19.0
blood_browser_version=v0.1.12
kernel_base=https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/20261223-b7cee793f541-0
kernel=vmlinux-6.18.65
arch=$(uname -m)
case $arch in
  x86_64)
    firecracker_sha=400ed33374acad0ab938d0462bfcc4b86a972ea0ae36c8caaab2cf9dc9df5d4a
    kernel_sha=bb7efee17a28f5b360fc7e60f25e5cc74b0cf12106e6aee05e9b6193b9028569
    blood_browser_asset=blood-browser-linux-x64.gz
    blood_browser_sha=8671c280575f8b568869f02c2dc51c84338bcbe4a8cd6ff359641ea9d3a6fd2c ;;
  aarch64)
    firecracker_sha=73ff6d342a3a318c8c233325dbcbc422ee40713ea174d53c190bf76cd2f6d19d
    kernel_sha=9eb3a710ba2a82a51049c0fd0493b0178fb4073c3d8996fb01cbf1efc193a6dc
    blood_browser_asset=blood-browser-linux-arm64.gz
    blood_browser_sha=8280d911ca4b123d770bdae730066028b949377da358ce9e8a40d217397af449 ;;
  *) echo "smortbox needs an x86_64 or aarch64 machine, not $arch" >&2; exit 1 ;;
esac

root=$(cd "$(dirname "$0")/.." && pwd)
if [ -x "$root/bin/smortbox" ]; then
  # A download with ready-made programs.
  server=$root/bin/smortbox agent=$root/bin/smortbox-agent
else
  server=$root/rust/target/release/smortbox
  agent=$root/rust/target/$arch-unknown-linux-musl/release/smortbox-agent
fi
# Optional overrides for custom prebuilt server/agent binaries.
server=${SMORTBOX_SERVER:-$server}
agent=${SMORTBOX_AGENT_BINARY:-$agent}
data=/var/lib/smortbox

fail() { echo "install: $*" >&2; exit 1; }
[ "$(id -u)" = 0 ] || fail "run this with sudo"
[ -e /dev/kvm ] || fail "/dev/kvm is missing. This machine doesn't support KVM, or it's turned off."
for binary in "$server" "$agent"; do
  [ -x "$binary" ] || fail "$binary is missing. Build smortbox first (see the top of this file)."
done
# Before anything is replaced: a download for another kind of processor doesn't start here.
"$server" help >/dev/null 2>&1 || fail "$server doesn't run on this machine ($arch)"
for tool in curl docker nft mkfs.ext4 openssl setpriv; do
  command -v "$tool" >/dev/null || fail "$tool is missing. Try: apt install curl docker.io e2fsprogs nftables openssl util-linux"
done
if [ "$install_blood_browser" = 1 ]; then
  if [ -n "${SMORTBOX_BLOOD_BROWSER_BINARY:-}" ]; then
    [ -x "$SMORTBOX_BLOOD_BROWSER_BINARY" ] || fail "$SMORTBOX_BLOOD_BROWSER_BINARY is missing or not executable"
  else
    command -v gzip >/dev/null || fail "gzip is missing. Try: apt install gzip"
  fi
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
download() { # url, sha256, file
  curl -fsSL --retry 3 -o "$3" "$1"
  echo "$2  $3" | sha256sum --check --quiet || fail "$1 has the wrong checksum"
}

echo "Installing Firecracker $firecracker_version"
name=firecracker-$firecracker_version-$arch
download "https://github.com/firecracker-microvm/firecracker/releases/download/$firecracker_version/$name.tgz" "$firecracker_sha" "$work/firecracker.tgz"
tar -xzf "$work/firecracker.tgz" -C "$work"
install -m 755 "$work/release-$firecracker_version-$arch/$name" /usr/local/bin/firecracker

echo "Installing smortbox"
getent group kvm >/dev/null || groupadd --system kvm
id smortbox >/dev/null 2>&1 || useradd --system --home-dir "$data" --shell /usr/sbin/nologin smortbox
install -d -m 755 /usr/local/lib/smortbox
install -d -m 750 -o smortbox -g smortbox "$data"
install -d -m 755 "$data/images"
install -m 755 "$server" /usr/local/bin/smortbox
install -m 755 "$root/deploy/network.sh" /usr/local/lib/smortbox/network.sh
download "$kernel_base/$arch/$kernel" "$kernel_sha" "$work/vmlinux"
install -m 644 "$work/vmlinux" "$data/vmlinux"

echo "Building the default image"
"$root/deploy/build-image.sh" default "$root/images/default" "$agent" "$data/images"

if [ ! -e /etc/smortbox/smortbox.env ]; then
  install -d -m 755 /etc/smortbox
  install -m 600 /dev/null /etc/smortbox/smortbox.env
  cat >/etc/smortbox/smortbox.env <<CONFIG
SMORTBOX_API_KEY=$(openssl rand -hex 32)
SMORTBOX_BACKEND=firecracker
SMORTBOX_DATA=$data
SMORTBOX_DB=$data/smortbox.db
SMORTBOX_MAX_SANDBOXES=5
CONFIG
fi

# Some systems only let root use KVM.
echo 'KERNEL=="kvm", GROUP="kvm", MODE="0660"' >/etc/udev/rules.d/99-smortbox-kvm.rules
udevadm control --reload && udevadm trigger --name-match=kvm && udevadm settle

bb_token=""
if [ "$install_blood_browser" = 1 ]; then
  echo "Installing Blood Browser $blood_browser_version"
  if [ -n "${SMORTBOX_BLOOD_BROWSER_BINARY:-}" ]; then
    install -m 755 "$SMORTBOX_BLOOD_BROWSER_BINARY" /usr/local/bin/blood-browser
  else
    bb_url="https://github.com/context-dot-dev/blood-browser/releases/download/$blood_browser_version/$blood_browser_asset"
    download "$bb_url" "$blood_browser_sha" "$work/$blood_browser_asset"
    gzip -dc "$work/$blood_browser_asset" >"$work/blood-browser"
    install -m 755 "$work/blood-browser" /usr/local/bin/blood-browser
  fi
  if ! /usr/local/bin/blood-browser --version >/dev/null 2>&1 \
    && ! /usr/local/bin/blood-browser --help >/dev/null 2>&1; then
    fail "/usr/local/bin/blood-browser doesn't run on this machine ($arch)"
  fi

  bb_token=$(sed -n 's/^SMORTBOX_BLOOD_BROWSER_TOKEN=//p' /etc/smortbox/smortbox.env | tail -1)
  if [ -z "$bb_token" ]; then
    bb_token=$(openssl rand -hex 32)
    printf 'SMORTBOX_BLOOD_BROWSER_TOKEN=%s\n' "$bb_token" >>/etc/smortbox/smortbox.env
  fi
  if ! grep -q '^SMORTBOX_BLOOD_BROWSER_URL=' /etc/smortbox/smortbox.env; then
    printf 'SMORTBOX_BLOOD_BROWSER_URL=http://127.0.0.1:9223\n' >>/etc/smortbox/smortbox.env
  fi
  install -m 600 -o smortbox -g smortbox /dev/null /etc/smortbox/blood-browser.token
  printf '%s\n' "$bb_token" >/etc/smortbox/blood-browser.token

  install -m 644 "$root/deploy/smortbox-blood-browser.service" /etc/systemd/system/smortbox-blood-browser.service
fi

install -m 644 "$root/deploy/smortbox.service" "$root/deploy/smortbox-network.service" /etc/systemd/system/
systemctl daemon-reload
systemctl enable --quiet smortbox-network smortbox
systemctl restart smortbox-network smortbox
if [ "$install_blood_browser" = 1 ]; then
  systemctl enable --quiet smortbox-blood-browser
  systemctl restart smortbox-blood-browser
fi

port=$(sed -n 's/^SMORTBOX_PORT=//p' /etc/smortbox/smortbox.env | tail -1)
url=http://127.0.0.1:${port:-8080}
for _ in $(seq 50); do
  if systemctl is-active --quiet smortbox && curl -fs -m 2 -o /dev/null "$url/healthz"; then
    echo "smortbox is running on $url"
    echo "Your API key is in /etc/smortbox/smortbox.env"
    if [ "$install_blood_browser" = 1 ]; then
      bb_port=$(sed -n 's/^SMORTBOX_BLOOD_BROWSER_PORT=//p' /etc/smortbox/smortbox.env | tail -1)
      bb_listen="http://127.0.0.1:${bb_port:-9223}"
      bb_ok=0
      for _ in $(seq 50); do
        if systemctl is-active --quiet smortbox-blood-browser \
          && curl -fs -m 2 -H "Authorization: Bearer $bb_token" -o /dev/null "$bb_listen/ready"; then
          bb_ok=1
          break
        fi
        sleep 0.2
      done
      if [ "$bb_ok" != 1 ]; then
        journalctl -u smortbox-blood-browser -n 30 --no-pager >&2
        fail "smortbox-blood-browser did not start"
      fi
      echo "blood-browser is running on $bb_listen"
    fi
    exit 0
  fi
  sleep 0.2
done
journalctl -u smortbox -u smortbox-network -n 30 --no-pager >&2
fail "smortbox did not start"
