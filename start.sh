#!/usr/bin/env bash
# Starts Wattmarea for development: PostgreSQL, test mailbox, web and server.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

# Docker, or a compatible one if it is what this machine has.
engine=${ENGINE:-$(command -v docker || command -v podman || echo docker)}
for cmd in cargo npm "$engine" openssl; do
  command -v "$cmd" >/dev/null || { echo "Not installed: $cmd" >&2; exit 1; }
done

if [[ ! -f .env ]]; then
  (umask 077 && sed "s/^APP_SECRET=.*/APP_SECRET=$(openssl rand -hex 32)/" .env.example > .env)
  echo "==> Created .env"
fi
set -a
. ./.env
set +a

echo "==> PostgreSQL and test mailbox"
"$engine" compose up -d db mail >/dev/null
ready=false
for _ in {1..30}; do
  if "$engine" compose exec -T db pg_isready -q -h 127.0.0.1 -U wattmarea >/dev/null 2>&1; then
    ready=true
    break
  fi
  sleep 1
done
$ready || { echo "PostgreSQL is not responding. See: docker compose logs db" >&2; exit 1; }

if [[ ! -d web/node_modules || web/package-lock.json -nt web/node_modules/.package-lock.json ]]; then
  echo "==> Web dependencies"
  npm --prefix web ci
fi
if [[ ! -f web/dist/index.html || -n "$(find web -path web/node_modules -prune -o -path web/dist -prune -o -type f -newer web/dist/index.html -print -quit)" ]]; then
  echo "==> Building the web app"
  npm --prefix web run build
fi

echo "==> Web:    ${PUBLIC_URL:-http://localhost:8090}"
echo "==> Emails: http://localhost:8025"
echo "==> Ctrl+C stops the server. The database stays up; to stop it: docker compose stop"
exec cargo run
