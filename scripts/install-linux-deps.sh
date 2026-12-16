#!/usr/bin/env bash
# System libraries GPUI needs to build on Debian/Ubuntu.
set -euo pipefail
SUDO=$([[ $EUID -eq 0 ]] && echo "" || echo "sudo")
$SUDO apt-get update -q
$SUDO apt-get install -y -q --no-install-recommends \
  pkg-config libfontconfig-dev libfreetype-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libwayland-dev libvulkan-dev libx11-xcb-dev libxcb1-dev libzstd-dev libasound2-dev \
  libssl-dev libdbus-1-dev
