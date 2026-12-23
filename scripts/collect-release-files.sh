#!/usr/bin/env bash
# Gathers the installers that cargo-packager built for one platform and
# notes which file installed copies download as their update.
#
#   scripts/collect-release-files.sh <packages dir> <output dir> <platform> <target>
#
# <platform> is the updater's name for it, such as windows-x86_64.
set -euo pipefail

packages=$1 out=$2 platform=$3 target=$4
mkdir -p "$out"

shopt -s nullglob
for file in "$packages"/*.deb "$packages"/*.rpm "$packages"/*.AppImage "$packages"/*.dmg "$packages"/*-setup.exe; do
  cp "$file" "$out/"
  if [ -f "$file.sig" ]; then cp "$file.sig" "$out/"; fi
done

# macOS updates replace the whole app bundle, packed as a tarball. Both
# architectures produce the same name, so the target goes into it.
bundle=""
for file in "$packages"/*.app.tar.gz; do bundle=$file; done
if [ -n "$bundle" ]; then
  cp "$bundle" "$out/Kastell_$target.app.tar.gz"
  if [ -f "$bundle.sig" ]; then cp "$bundle.sig" "$out/Kastell_$target.app.tar.gz.sig"; fi
fi

# The update package, as copied to the output directory.
update=""
case "$platform" in
  windows-*) format=nsis; for file in "$packages"/*-setup.exe; do update="$out/$(basename "$file")"; done ;;
  macos-*) format=app; [ -n "$bundle" ] && update="$out/Kastell_$target.app.tar.gz" ;;
  linux-*) format=appimage; for file in "$packages"/*.AppImage; do update="$out/$(basename "$file")"; done ;;
  *) echo "unknown platform $platform" >&2; exit 1 ;;
esac
if [ -z "$update" ]; then
  echo "no update package for $platform in $packages" >&2
  exit 1
fi
if [ ! -f "$update.sig" ]; then
  echo "::warning::$update has no signature; it cannot be offered as an update"
else
  printf '{"platform":"%s","file":"%s","format":"%s","signature":"%s"}\n' \
    "$platform" "$(basename "$update")" "$format" "$(tr -d '\n' < "$update.sig")" > "$out/update-$platform.json"
fi
ls -l "$out"
