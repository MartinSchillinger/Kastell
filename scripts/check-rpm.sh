#!/usr/bin/env bash
# Installs an RPM package in a container of each distribution it is meant
# for, and checks that every library the programs need is there.
#
#   scripts/check-rpm.sh <package.rpm>
#
# Needs Docker and a network connection.
set -euo pipefail

package=$(realpath "$1")
images=(
  docker.io/library/fedora:latest
  docker.io/library/almalinux:10
  docker.io/opensuse/leap:16.0
  docker.io/opensuse/tumbleweed:latest
)

for image in "${images[@]}"; do
  echo "::group::$image"
  docker run --rm -i -v "$package:/tmp/kastell.rpm:ro" "$image" bash -euo pipefail <<'CHECK'
    if command -v zypper > /dev/null; then
      zypper --non-interactive install --allow-unsigned-rpm /tmp/kastell.rpm
    else
      dnf install -y /tmp/kastell.rpm
    fi

    missing=$(ldd /usr/bin/kastell /usr/bin/kastell-mcp | grep "not found" || true)
    # Loaded while Kastell runs, so ldd does not list them.
    for library in libvulkan.so.1 libwayland-client.so.0; do
      ldconfig -p | grep -q "$library" || missing+=" $library"
    done
    if [ -n "$missing" ]; then
      echo "missing libraries: $missing" >&2
      exit 1
    fi

    # Mail links reach Kastell through its desktop entry.
    grep -q '^MimeType=.*x-scheme-handler/mailto' /usr/share/applications/kastell.desktop

    rpm -e kastell
    test ! -e /usr/bin/kastell
CHECK
  echo "::endgroup::"
  echo "$image: ok"
done
