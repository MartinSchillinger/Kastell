#!/usr/bin/env bash
# Starts the jobs of a failed run again that GitHub cancelled because no
# runner was free, usually a Mac. Used by .github/workflows/retry-macos.yml.
# Usage: GH_REPO=<owner/repo> scripts/retry-macos.sh <run id>
set -euo pipefail
run=$1

# Such a job never got a runner and has no steps. GitHub also writes a note
# ("not acquired by Runner"), but that can come minutes after the run ended.
jobs=$(gh api "repos/$GH_REPO/actions/runs/$run/jobs?per_page=100" --jq '
  .jobs[] | select(.conclusion == "failure" or .conclusion == "cancelled")
  | (if .conclusion == "cancelled" and (.runner_id // 0) == 0 and (.steps | length) == 0
     then "waited" else .conclusion end) + " " + .name')
again=""
while read -r result name; do
  case "$result" in
    failure) echo "$name failed; that needs a person"; exit 0 ;;
    waited) echo "$name got no runner"; again=yes ;;
  esac
done <<< "$jobs"
if [ -n "$again" ]; then
  gh api -X POST "repos/$GH_REPO/actions/runs/$run/rerun-failed-jobs"
fi
