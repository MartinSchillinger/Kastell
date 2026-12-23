#!/usr/bin/env bash
# Builds an RPM package (Fedora, RHEL, openSUSE) from the .deb package that
# cargo-packager made, since cargo-packager cannot build one itself. Both
# packages so carry the same files.
#
#   scripts/build-rpm.sh <packages dir>
#
# Needs dpkg-deb and rpmbuild (apt: rpm). The package goes next to the .deb.
set -euo pipefail

packages=$(cd "$1" && pwd)
root=$(cd "$(dirname "$0")/.." && pwd)

shopt -s nullglob
debs=("$packages"/*.deb)
if [ ${#debs[@]} -ne 1 ]; then
  echo "expected one .deb in $packages, found ${#debs[@]}" >&2
  exit 1
fi
deb=${debs[0]}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
dpkg-deb -x "$deb" "$work/files"
install -Dm644 "$root/LICENSE" "$work/files/usr/share/licenses/kastell/LICENSE"

case "$(dpkg-deb -f "$deb" Architecture)" in
  amd64) arch=x86_64 ;;
  arm64) arch=aarch64 ;;
  *) echo "no RPM architecture for $deb" >&2; exit 1 ;;
esac

# An RPM version has no hyphen. "~" sorts before the final version, as a
# pre-release should.
version=$(dpkg-deb -f "$deb" Version | tr - '~')

rpmbuild -bb --quiet --target "$arch" \
  --define "_topdir $work/build" --define "_rpmdir $packages" \
  --define "_rpmfilename %%{name}-%%{version}-%%{release}.%%{arch}.rpm" \
  --define "app_version $version" --define "app_files $work/files" \
  "$root/scripts/kastell.spec"
ls -l "$packages"/*.rpm
