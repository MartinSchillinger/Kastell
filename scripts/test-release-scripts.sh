#!/usr/bin/env bash
# Checks collect-release-files.sh and update-manifest.py with fake packages,
# and retry-macos.sh with a fake GitHub.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

fake() { # <dir> <file> [signed]
  mkdir -p "$1"; echo "package" > "$1/$2"
  if [ "${3:-}" = signed ]; then printf 'c2lnbmF0dXJl\n' > "$1/$2.sig"; fi
}

for arch in x86_64 aarch64; do
  fake "$work/linux-$arch" "kastell_0.2.0_$arch.AppImage" signed
  fake "$work/linux-$arch" "kastell_0.2.0_$arch.deb"
  fake "$work/linux-$arch" "kastell-0.2.0-1.$arch.rpm" signed
  fake "$work/macos-$arch" "Kastell.app.tar.gz" signed
  fake "$work/macos-$arch" "Kastell_0.2.0_$arch.dmg"
  fake "$work/windows-$arch" "Kastell_0.2.0_$arch-setup.exe" signed
done
"$here/collect-release-files.sh" "$work/linux-x86_64" "$work/dist" linux-x86_64 x86_64-unknown-linux-gnu > /dev/null
"$here/collect-release-files.sh" "$work/linux-aarch64" "$work/dist" linux-aarch64 aarch64-unknown-linux-gnu > /dev/null
"$here/collect-release-files.sh" "$work/macos-x86_64" "$work/dist" macos-x86_64 x86_64-apple-darwin > /dev/null
"$here/collect-release-files.sh" "$work/macos-aarch64" "$work/dist" macos-aarch64 aarch64-apple-darwin > /dev/null
"$here/collect-release-files.sh" "$work/windows-x86_64" "$work/dist" windows-x86_64 x86_64-pc-windows-msvc > /dev/null
"$here/collect-release-files.sh" "$work/windows-aarch64" "$work/dist" windows-aarch64 aarch64-pc-windows-msvc > /dev/null

# Both macOS bundles survive under their own names.
test -f "$work/dist/Kastell_x86_64-apple-darwin.app.tar.gz"
test -f "$work/dist/Kastell_aarch64-apple-darwin.app.tar.gz.sig"

# The Linux packages come along, although only the AppImage is an update.
for arch in x86_64 aarch64; do
  test -f "$work/dist/kastell_0.2.0_$arch.deb"
  test -f "$work/dist/kastell-0.2.0-1.$arch.rpm"
  test -f "$work/dist/kastell-0.2.0-1.$arch.rpm.sig"
done

python3 "$here/update-manifest.py" "$work/dist" 0.2.0 https://example.com/v0.2.0 > "$work/latest.json"
python3 - "$work/latest.json" <<'PY'
import json, sys
m = json.load(open(sys.argv[1]))
assert m["version"] == "0.2.0", m
assert len(m["platforms"]) == 6, m
w = m["platforms"]["windows-aarch64"]
assert w == {"url": "https://example.com/v0.2.0/Kastell_0.2.0_aarch64-setup.exe", "signature": "c2lnbmF0dXJl", "format": "nsis"}, w
assert m["platforms"]["macos-aarch64"]["url"].endswith("/Kastell_aarch64-apple-darwin.app.tar.gz")
assert m["platforms"]["linux-x86_64"]["format"] == "appimage"
PY

# A missing platform fails the release.
rm "$work/dist/update-windows-aarch64.json"
if python3 "$here/update-manifest.py" "$work/dist" 0.2.0 https://example.com 2> /dev/null; then
  echo "a manifest without windows-aarch64 must fail" >&2; exit 1
fi

# The first manifest of a release has no macOS yet.
rm "$work/dist"/update-macos-*.json
REQUIRED_PLATFORMS=linux-x86_64,linux-aarch64,windows-x86_64 \
  python3 "$here/update-manifest.py" "$work/dist" 0.2.0 https://example.com > "$work/latest.json"
python3 -c 'import json, sys; assert len(json.load(open(sys.argv[1]))["platforms"]) == 3' "$work/latest.json"
if REQUIRED_PLATFORMS=linux-x86_64,windows-aarch64 \
  python3 "$here/update-manifest.py" "$work/dist" 0.2.0 https://example.com 2> /dev/null; then
  echo "a required platform without a package must fail" >&2; exit 1
fi

# The macOS packages join a release that is already out.
"$here/collect-release-files.sh" "$work/macos-x86_64" "$work/mac" macos-x86_64 x86_64-apple-darwin > /dev/null
"$here/collect-release-files.sh" "$work/macos-aarch64" "$work/mac" macos-aarch64 aarch64-apple-darwin > /dev/null
REQUIRED_PLATFORMS=macos-x86_64,macos-aarch64 \
  python3 "$here/update-manifest.py" "$work/mac" 0.2.0 https://example.com "$work/latest.json" > "$work/with-mac.json"
python3 - "$work/latest.json" "$work/with-mac.json" <<'PY'
import json, sys
before, after = (json.load(open(path)) for path in sys.argv[1:])
macs = {"macos-x86_64", "macos-aarch64"}
assert set(after["platforms"]) == set(before["platforms"]) | macs, after
for macos in macs:
    del after["platforms"][macos]
assert after == before, after
PY
if REQUIRED_PLATFORMS=macos-x86_64 \
  python3 "$here/update-manifest.py" "$work/mac" 0.2.1 https://example.com "$work/latest.json" 2> /dev/null; then
  echo "packages must not join the manifest of another version" >&2; exit 1
fi

# A run is started again if a job got no runner, and only then.
mkdir "$work/bin"
cat > "$work/bin/gh" <<'GH'
#!/usr/bin/env bash
if [ "$2" = -X ]; then echo "started again"; else jq -r "$4" "$JOBS"; fi
GH
chmod +x "$work/bin/gh"
retried() { # <jobs as JSON>
  echo "{\"jobs\": [$1]}" > "$work/jobs.json"
  JOBS="$work/jobs.json" GH_REPO=a/b PATH="$work/bin:$PATH" "$here/retry-macos.sh" 1 | grep -q "started again"
}
ok='{"name": "Build x86_64-unknown-linux-gnu", "conclusion": "success", "runner_id": 7, "steps": [{}]}'
waited='{"name": "Build aarch64-apple-darwin", "conclusion": "cancelled", "runner_id": 0, "steps": []}'
stopped='{"name": "Build aarch64-apple-darwin", "conclusion": "cancelled", "runner_id": 8, "steps": [{}]}'
failed='{"name": "Build x86_64-pc-windows-msvc", "conclusion": "failure", "runner_id": 9, "steps": [{}]}'
retried "$ok, $waited" || { echo "a job without a runner must start again" >&2; exit 1; }
for jobs in "$ok" "$ok, $stopped" "$waited, $failed"; do
  if retried "$jobs"; then echo "must not start again: $jobs" >&2; exit 1; fi
done

# Every action is named by its commit: a tag can be moved to other code.
if grep -rnE '^[^#]*uses: [^.]' "$here/../.github/workflows" | grep -vE '@[0-9a-f]{40} # v'; then
  echo "name these actions by commit, with the version as a comment" >&2; exit 1
fi
echo "release scripts ok"
