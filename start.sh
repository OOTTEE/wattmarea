#!/usr/bin/env bash
# Arranca Wattmarea en desarrollo: PostgreSQL, buzón de pruebas, web y servidor.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

for cmd in cargo npm podman openssl; do
  command -v "$cmd" >/dev/null || { echo "Falta instalar: $cmd" >&2; exit 1; }
done

if [[ ! -f .env ]]; then
  (umask 077 && sed "s/^APP_SECRET=.*/APP_SECRET=$(openssl rand -hex 32)/" .env.example > .env)
  echo "==> Creado .env"
fi
set -a
. ./.env
set +a

echo "==> PostgreSQL y buzón de pruebas"
podman compose up -d db mail >/dev/null
ready=false
for _ in {1..30}; do
  if podman compose exec -T db pg_isready -q -h 127.0.0.1 -U wattmarea >/dev/null 2>&1; then
    ready=true
    break
  fi
  sleep 1
done
$ready || { echo "PostgreSQL no responde. Mira: podman compose logs db" >&2; exit 1; }

if [[ ! -d web/node_modules || web/package-lock.json -nt web/node_modules/.package-lock.json ]]; then
  echo "==> Dependencias de la web"
  npm --prefix web ci
fi
if [[ ! -f web/dist/index.html || -n "$(find web -path web/node_modules -prune -o -path web/dist -prune -o -type f -newer web/dist/index.html -print -quit)" ]]; then
  echo "==> Compilando la web"
  npm --prefix web run build
fi

echo "==> Web:   ${PUBLIC_URL:-http://localhost:8090}"
echo "==> Mails: http://localhost:8025"
echo "==> Ctrl+C para el servidor. La base de datos sigue activa: podman compose stop"
exec cargo run
