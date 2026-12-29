#!/usr/bin/env bash
# Prepares a version: raises the number, closes the changes, and creates the commit and the tag.
#   ./release.sh patch|minor|major
# Pushes nothing: at the end it says how to publish or undo it.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

fail() { echo "$*" >&2; exit 1; }

current=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
[[ $current =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)$ ]] || fail "Cannot parse the version in Cargo.toml: $current"
major=${BASH_REMATCH[1]} minor=${BASH_REMATCH[2]} patch=${BASH_REMATCH[3]}
case ${1:-} in
  patch) next=$major.$minor.$((patch + 1)) ;;
  minor) next=$major.$((minor + 1)).0 ;;
  major) next=$((major + 1)).0.0 ;;
  *) fail "Usage: $0 patch|minor|major (now $current)" ;;
esac

# The commit and the tag are public, and carry the email of whoever creates them.
[[ $(git var GIT_COMMITTER_IDENT) == *@users.noreply.github.com\>* && $(git var GIT_AUTHOR_IDENT) == *@users.noreply.github.com\>* ]] ||
  fail "Git would use a personal email. Set the GitHub one: git config user.email ID+USER@users.noreply.github.com"
[[ $(git branch --show-current) == main ]] || fail "Versions are created from main."
[[ -z $(git status --porcelain) ]] || fail "There are uncommitted changes."
git fetch -q --tags origin main
git merge-base --is-ancestor origin/main HEAD || fail "GitHub has changes that are missing here."
if git rev-parse -q --verify "refs/tags/v$next" >/dev/null; then fail "Tag v$next already exists."; fi
git rev-parse -q --verify "refs/tags/v$current" >/dev/null || fail "Tag v$current of the current version is missing."

pending=$(awk '/^## \[/ { inside = /^## \[Unreleased\]/; next } /^\[/ { inside = 0 } inside && /^- /' CHANGELOG.md)
[[ -n $pending ]] || fail "There are no changes under 'Unreleased' in CHANGELOG.md."

# If anything fails from here on, the files go back to how they were: there were no uncommitted changes.
undo() {
  trap - ERR INT TERM
  git checkout -q HEAD -- Cargo.toml Cargo.lock CHANGELOG.md
  fail "The version was not created: everything is as it was."
}
trap undo ERR INT TERM

echo "==> $current → $next"
sed -i "0,/^version = \"$current\"\$/s//version = \"$next\"/" Cargo.toml
cargo update --quiet --offline --workspace
repo=https://github.com/OOTTEE/wattmarea
sed -i \
  -e "s|^## \[Unreleased\]\$|&\n\n## [$next] - $(date +%F)|" \
  -e "s|^\[Unreleased\]: .*|[Unreleased]: $repo/compare/v$next...HEAD\n[$next]: $repo/compare/v$current...v$next|" \
  CHANGELOG.md

./check.sh
git add Cargo.toml Cargo.lock CHANGELOG.md
git commit -q -m "Version $next"
trap - ERR INT TERM
git tag -a "v$next" -m "Wattmarea $next"

echo "==> Ready: v$next, only on this machine"
echo "    Publish: git push --atomic origin main v$next"
echo "    Undo:    git tag -d v$next && git reset --keep HEAD~1"
