#!/usr/bin/env python3
"""Writes latest.json, the manifest installed copies of Kastell read to find updates.

    scripts/update-manifest.py <dist dir> <version> <download base URL> [<manifest>]

Reads the update-<platform>.json files that collect-release-files.sh left in
<dist dir>. The format is cargo-packager-updater's static manifest.

Every platform in REQUIRED_PLATFORMS (comma-separated, default: all six)
must have a signed update package, or the script fails.

With <manifest>, the platforms are added to that latest.json of the same
version. The macOS packages join a release that way.
"""

import datetime
import json
import os
import pathlib
import sys

ALL_PLATFORMS = [
    "linux-x86_64",
    "linux-aarch64",
    "macos-x86_64",
    "macos-aarch64",
    "windows-x86_64",
    "windows-aarch64",
]


def manifest(dist: pathlib.Path, version: str, base_url: str) -> dict:
    platforms = {}
    for entry in sorted(dist.glob("update-*.json")):
        data = json.loads(entry.read_text())
        platforms[data["platform"]] = {
            "url": f"{base_url.rstrip('/')}/{data['file']}",
            "signature": data["signature"],
            "format": data["format"],
        }
    required = os.environ.get("REQUIRED_PLATFORMS") or ",".join(ALL_PLATFORMS)
    missing = [p for p in required.split(",") if p and p not in platforms]
    if missing:
        sys.exit(f"no signed update package for: {', '.join(missing)}")
    return {
        "version": version,
        "pub_date": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "platforms": platforms,
    }


if __name__ == "__main__":
    if len(sys.argv) not in (4, 5):
        sys.exit(__doc__)
    dist, version, base_url = sys.argv[1:4]
    result = manifest(pathlib.Path(dist), version, base_url)
    if len(sys.argv) == 5:
        released = json.loads(pathlib.Path(sys.argv[4]).read_text())
        if released["version"] != version:
            sys.exit(f"{sys.argv[4]} is for version {released['version']}, not {version}")
        released["platforms"].update(result["platforms"])
        result = released
    print(json.dumps(result, indent=2))
