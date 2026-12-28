# syntax=docker/dockerfile:1
# Smortbox ci template: lean CI and release automation tooling on top of
# smortbox:default (gh, jq, ripgrep, docker-cli, rsync, zstd, openssh-client).
#
# Preserves all Firecracker guest requirements from smortbox:default:
# /bin/sh, UID 1000 user `sandbox`, tini, iproute2, util-linux (setsid/mount/setpriv).
#
# Build for Docker:
#   deploy/build-image.sh ci images/ci
# Build for Firecracker:
#   sudo deploy/build-image.sh ci images/ci "$agent" /var/lib/smortbox/images

FROM smortbox:default

USER root

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update \
  && apt-get install -y --no-install-recommends \
    docker-cli \
    gh \
    jq \
    openssh-client \
    ripgrep \
    rsync \
    zstd \
  && rm -rf /var/lib/apt/lists/* \
  && install -d -o 1000 -g 1000 -m 0700 /home/sandbox/.ssh

USER sandbox
WORKDIR /work
