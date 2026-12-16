#!/usr/bin/env bash
# Installs the system libraries GPUI needs to build Kastell on Linux.
#
#   scripts/install-linux-deps.sh           install them (uses sudo)
#   scripts/install-linux-deps.sh --check   only report what is missing
#
# Supports apt (Debian, Ubuntu, Mint), dnf (Fedora, RHEL), pacman (Arch,
# Manjaro) and zypper (openSUSE).
set -euo pipefail

# pkg-config modules that the Rust crates look for.
MODULES=(fontconfig freetype2 xkbcommon xkbcommon-x11 wayland-client vulkan x11-xcb xcb libzstd alsa openssl dbus-1)

check() {
  if ! command -v pkg-config >/dev/null; then
    echo "pkg-config is missing."
    return 1
  fi
  local missing=()
  for module in "${MODULES[@]}"; do
    pkg-config --exists "$module" || missing+=("$module")
  done
  # Kastell draws with Vulkan; Mesa's lavapipe works without a GPU.
  if ! compgen -G "/usr/share/vulkan/icd.d/*.json" >/dev/null && ! compgen -G "/etc/vulkan/icd.d/*.json" >/dev/null; then
    missing+=("a Vulkan driver (mesa-vulkan-drivers)")
  fi
  if ((${#missing[@]})); then
    echo "Missing development files for: ${missing[*]}"
    echo "Install them with: scripts/install-linux-deps.sh"
    return 1
  fi
  echo "All system libraries for Kastell are installed."
}

if [[ "${1:-}" == "--check" ]]; then
  check
  exit $?
fi

SUDO=$([[ $EUID -eq 0 ]] && echo "" || echo "sudo")
if command -v apt-get >/dev/null; then
  $SUDO apt-get update -q
  $SUDO apt-get install -y -q --no-install-recommends \
    build-essential pkg-config libfontconfig-dev libfreetype-dev libxkbcommon-dev libxkbcommon-x11-dev \
    libwayland-dev libvulkan-dev libx11-xcb-dev libxcb1-dev libzstd-dev libasound2-dev \
    libssl-dev libdbus-1-dev mesa-vulkan-drivers
elif command -v dnf >/dev/null; then
  $SUDO dnf install -y \
    gcc gcc-c++ pkgconf-pkg-config fontconfig-devel freetype-devel libxkbcommon-devel libxkbcommon-x11-devel \
    wayland-devel vulkan-loader-devel libX11-devel libxcb-devel libzstd-devel alsa-lib-devel \
    openssl-devel dbus-devel mesa-vulkan-drivers
elif command -v pacman >/dev/null; then
  $SUDO pacman -S --needed --noconfirm \
    base-devel pkgconf fontconfig freetype2 libxkbcommon libxkbcommon-x11 wayland vulkan-icd-loader \
    libx11 libxcb zstd alsa-lib openssl dbus vulkan-swrast
elif command -v zypper >/dev/null; then
  $SUDO zypper install -y \
    gcc gcc-c++ pkg-config fontconfig-devel freetype2-devel libxkbcommon-devel libxkbcommon-x11-devel \
    wayland-devel vulkan-devel libX11-devel libxcb-devel libzstd-devel alsa-devel \
    libopenssl-devel dbus-1-devel Mesa-vulkan-device-select libvulkan_lvp
else
  echo "Unknown package manager. Install the development packages for: ${MODULES[*]}" >&2
  exit 1
fi
check
