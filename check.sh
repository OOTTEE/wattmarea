#!/usr/bin/env bash
# Checks the project. Only shows the output of what fails.
#   ./check.sh         everything, with integration tests (needs PostgreSQL)
#   ./check.sh quick   without integration tests or a database
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")" || exit 1

mode=${1:-full}
[[ $mode == full || $mode == quick ]] || { echo "Usage: $0 [full|quick]" >&2; exit 2; }

logs=$(mktemp -d)
trap 'rm -rf "$logs"' EXIT
failed=0

step() {
  local name=$1 start=$SECONDS
  shift
  if "$@" >"$logs/$name" 2>&1; then
    echo "ok     $name ($((SECONDS - start)) s)"
  else
    echo "FAILED $name"
    # Cargo's useful lines are at the end; the rest is usually compilation.
    grep -vE '^ *(Compiling|Checking|Downloaded|Downloading|Running) |^test .* ok$' "$logs/$name" | tail -n 60
    return 1
  fi
}

scripts() {
  local f
  for f in ./*.sh .github/*.sh; do bash -n "$f" || return 1; done
}

# Published migrations are already applied: changing them prevents startup.
migrations() {
  local base changed
  base=$(git merge-base HEAD origin/main) || { echo "origin/main not found"; return 1; }
  changed=$(git diff --name-only --no-renames --diff-filter=MD "$base" -- migrations) || return 1
  [[ -z $changed ]] || { echo "Create a new migration instead of changing: $changed"; return 1; }
}

# A single version, X.Y.Z, with its section in CHANGELOG.md.
version() {
  local v locked
  v=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
  [[ $v =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || { echo "Invalid version: $v"; return 1; }
  locked=$(sed -n '/^name = "wattmarea"$/{n;s/^version = "\(.*\)"$/\1/p}' Cargo.lock)
  [[ $locked == "$v" ]] || { echo "Cargo.toml says $v and Cargo.lock says $locked"; return 1; }
  grep -qF "## [$v] - " CHANGELOG.md || { echo "$v is missing from CHANGELOG.md"; return 1; }
  grep -qxF "## [Unreleased]" CHANGELOG.md || { echo "'Unreleased' is missing from CHANGELOG.md"; return 1; }
  .github/release-notes.sh "$v" >/dev/null
}

# Calculations don't know the database or the web: SQL goes in store.rs. In the assistant, run.rs joins both.
layers() {
  local files file pattern found status=0
  files=$(find src/{assistant,bill,energy,prices,sources,standby,tariff,usage} -name '*.rs' ! -name store.rs) || return 1
  while IFS= read -r file; do
    pattern='sqlx::(query|raw_sql)|PgPool|PgConnection|Transaction|AppState|axum|reqwest'
    case $file in
      src/assistant/run.rs) pattern='sqlx::(query|raw_sql)' ;;
      src/prices/pvpc.rs) pattern=${pattern%|reqwest} ;;
    esac
    found=$(grep -nE "$pattern" "$file")
    case $? in
      0) echo "$file must not use the database or the web:"; echo "$found"; status=1 ;;
      1) ;;
      *) echo "Cannot read $file"; status=1 ;;
    esac
  done <<<"$files"
  return $status
}

# No secret from a *.env in files that could end up in Git, nor the *.env itself.
# Names the key and the file, never the value.
secrets() {
  local file key value found status=0
  found=$(git ls-files --cached --others --exclude-standard -- '*.env') || return 1
  [[ -z $found ]] || { echo "Git does not ignore these secret files: $found"; status=1; }
  while IFS= read -r -d '' file; do
    [[ -r $file ]] || { echo "Cannot read $file"; status=1; continue; }
    while IFS='=' read -r key value; do
      value=${value#[\"\']}
      value=${value%[\"\']}
      # An email address without a user, like Mailpit's, is not a secret.
      [[ $key == SMTP_URL && $value != *@* ]] && continue
      [[ ${#value} -ge 8 ]] || continue
      found=$(git grep --untracked -lF -f <(printf '%s\n' "$value"))
      case $? in
        0) echo "$key from $file appears in: $found"; status=1 ;;
        1) ;;
        *) echo "Could not search for $key from $file"; status=1 ;;
      esac
    done < <(grep -E '^(APP_SECRET|TELEGRAM_BOT_TOKEN|SMTP_URL|POSTGRES_PASSWORD)=.' "$file")
  done < <(find . \( -name target -o -name node_modules -o -name .git \) -prune -o -name '*.env' -type f -print0)
  return $status
}

web() {
  local dir
  for dir in web web/openapi; do
    if [[ ! -d $dir/node_modules || $dir/package-lock.json -nt $dir/node_modules/.package-lock.json ]]; then
      npm --prefix "$dir" ci || return 1
    fi
  done
  npm --prefix web/openapi run check ||
    { echo "Update the types: npm --prefix web/openapi run generate"; return 1; }
  # Types only: leaves web/dist alone, as ./start.sh may be serving it.
  (cd web && npx --no-install tsc --noEmit)
}

database() {
  # Each test creates its temporary database from "postgres"; the application's is not touched.
  export DATABASE_URL=${TEST_DATABASE_URL:-postgres://wattmarea:wattmarea@localhost:5433/postgres}
  [[ -n ${TEST_DATABASE_URL:-} ]] && return 0
  # Docker, or a compatible one if it is what this machine has.
  local _ engine=${ENGINE:-$(command -v docker || command -v podman || echo docker)}
  "$engine" compose up -d db || return 1
  for _ in {1..30}; do
    "$engine" compose exec -T db pg_isready -q -h 127.0.0.1 -U wattmarea && return 0
    sleep 1
  done
  return 1
}

step web web & web_pid=$!
step scripts scripts || failed=1
step migrations migrations || failed=1
step version version || failed=1
step layers layers || failed=1
step secrets secrets || failed=1
step format cargo fmt --check || failed=1
# One after another: they share target/ and would block each other.
step clippy cargo clippy --all-targets -- -D warnings || failed=1
if [[ $mode == quick ]]; then
  step tests cargo test --lib || failed=1
elif step database database && step build cargo test --no-run; then
  step unit cargo test --lib & unit_pid=$!
  step integration cargo test --bins --test '*' || failed=1
  wait "$unit_pid" || failed=1
else
  failed=1
fi
wait "$web_pid" || failed=1

((failed)) && { echo "There are failures."; exit 1; }
echo "All good ($mode)."
