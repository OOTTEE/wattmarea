#!/usr/bin/env bash
# Prints what CHANGELOG.md says about a version, for its GitHub release.
#   .github/release-notes.sh X.Y.Z
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

version=${1:?Usage: $0 X.Y.Z}
notes=$(awk -v heading="## [$version]" '
  /^## \[/ { inside = index($0, heading) == 1; next }
  /^\[[^]]+\]: / { inside = 0 }
  inside' CHANGELOG.md)
[[ $notes == *"- "* ]] || { echo "CHANGELOG.md says nothing about $version" >&2; exit 1; }
# Command substitution drops the blank lines at the end; this drops the ones at the start.
sed '/./,$!d' <<<"$notes"
