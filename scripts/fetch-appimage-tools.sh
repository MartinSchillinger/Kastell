#!/usr/bin/env bash
# Puts the tools cargo-packager builds AppImages with into its tools folder
# and checks each one, so that a release is built with exactly these files.
# cargo-packager uses what is there and downloads nothing else.
#
#   scripts/fetch-appimage-tools.sh [<tools folder>]
#
# To move to a newer tool, change its address and checksum here and start the
# release workflow by hand without "publish".
set -euo pipefail

tools="${1:-$HOME/.cache/.cargo-packager/AppImage}"
arch=$(uname -m)
releases=https://github.com

# <file name> <address> <SHA-256>
case "$arch" in
  x86_64)
    files="
AppRun-x86_64 tauri-apps/binary-releases/releases/download/apprun-old/AppRun-x86_64 f30140a43a0a59e46db21bdefdf749b9e9f2c6946e92afabbacf98b8ae73fb4f
linuxdeploy-x86_64.AppImage tauri-apps/binary-releases/releases/download/linuxdeploy/linuxdeploy-x86_64.AppImage e762bea85c8eb0d4b3508d46e5c1f037f717d0f9303ae3b4aafc8b04991fa1ef
linuxdeploy-plugin-appimage.AppImage linuxdeploy/linuxdeploy-plugin-appimage/releases/download/1-alpha-20250213-1/linuxdeploy-plugin-appimage-x86_64.AppImage 992d502a248e14ab185448ddf6f6e7d25558cb84d4623c354c3af350c25fccb3
runtime AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"
    ;;
  aarch64)
    files="
AppRun-aarch64 tauri-apps/binary-releases/releases/download/apprun-old/AppRun-aarch64 072f17c0895a85c490282fe5395c5007e5fc75da727e553b3b8fb680feb11578
linuxdeploy-aarch64.AppImage tauri-apps/binary-releases/releases/download/linuxdeploy/linuxdeploy-aarch64.AppImage b12b5cc57bd0921e1f98d73f58aa364503bc1a27f54b7a69fd2870bce7fa2f55
linuxdeploy-plugin-appimage.AppImage linuxdeploy/linuxdeploy-plugin-appimage/releases/download/1-alpha-20250213-1/linuxdeploy-plugin-appimage-aarch64.AppImage 83c292149274965a865dcd44c135cfca8ba28c6b7de3eb628d4b8b5f248af17c
runtime AppImage/type2-runtime/releases/download/20251108/runtime-aarch64 00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444"
    ;;
  *)
    echo "No AppImage tools for $arch" >&2
    exit 1
    ;;
esac

mkdir -p "$tools"
while read -r name path sum; do
  [ -n "$name" ] || continue
  # Under another name until it is checked: cargo-packager takes any file
  # that is there.
  curl -fsSL --retry 3 -o "$tools/$name.part" "$releases/$path"
  echo "$sum  $tools/$name.part" | sha256sum --check --quiet
  # Not 0764 as cargo-packager sets it, which appimagetool rejects for AppRun.
  chmod 755 "$tools/$name.part"
  mv "$tools/$name.part" "$tools/$name"
done <<< "$files"

# The program at the start of every AppImage. Without this, appimagetool
# downloads the newest one by itself.
if [ -n "${GITHUB_ENV:-}" ]; then
  echo "LDAI_RUNTIME_FILE=$tools/runtime" >> "$GITHUB_ENV"
fi
