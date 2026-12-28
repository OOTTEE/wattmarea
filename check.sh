#!/usr/bin/env bash
# Comprueba el proyecto. Solo enseña la salida de lo que falla.
#   ./check.sh          todo, con pruebas de integración (necesita PostgreSQL)
#   ./check.sh rapido   sin pruebas de integración ni base de datos
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")" || exit 1

mode=${1:-todo}
[[ $mode == todo || $mode == rapido ]] || { echo "Uso: $0 [todo|rapido]" >&2; exit 2; }

logs=$(mktemp -d)
trap 'rm -rf "$logs"' EXIT
failed=0

step() {
  local name=$1 start=$SECONDS
  shift
  if "$@" >"$logs/$name" 2>&1; then
    echo "ok     $name ($((SECONDS - start)) s)"
  else
    echo "FALLA  $name"
    # Las líneas útiles de cargo están al final; el resto suele ser compilación.
    grep -vE '^ *(Compiling|Checking|Downloaded|Downloading|Running) |^test .* ok$' "$logs/$name" | tail -n 60
    return 1
  fi
}

scripts() {
  local f
  for f in ./*.sh .github/*.sh; do bash -n "$f" || return 1; done
}

# Las migraciones publicadas ya están aplicadas: cambiarlas impide arrancar.
migrations() {
  local base changed
  base=$(git merge-base HEAD origin/main) || { echo "No encuentro origin/main"; return 1; }
  changed=$(git diff --name-only --no-renames --diff-filter=MD "$base" -- migrations) || return 1
  [[ -z $changed ]] || { echo "Crea una migración nueva en vez de cambiar: $changed"; return 1; }
}

# Una sola versión, X.Y.Z, con su apartado en CHANGELOG.md.
version() {
  local v locked
  v=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
  [[ $v =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || { echo "Versión no válida: $v"; return 1; }
  locked=$(sed -n '/^name = "wattmarea"$/{n;s/^version = "\(.*\)"$/\1/p}' Cargo.lock)
  [[ $locked == "$v" ]] || { echo "Cargo.toml dice $v y Cargo.lock, $locked"; return 1; }
  grep -qF "## [$v] - " CHANGELOG.md || { echo "Falta $v en CHANGELOG.md"; return 1; }
  grep -qxF "## [Sin publicar]" CHANGELOG.md || { echo "Falta «Sin publicar» en CHANGELOG.md"; return 1; }
}

# Ningún secreto de un *.env en ficheros que puedan acabar en Git, ni el propio *.env.
# Nombra la clave y el fichero, nunca el valor.
secrets() {
  local file key value found status=0
  found=$(git ls-files --cached --others --exclude-standard -- '*.env') || return 1
  [[ -z $found ]] || { echo "Git no ignora estos ficheros de claves: $found"; status=1; }
  while IFS= read -r -d '' file; do
    [[ -r $file ]] || { echo "No puedo leer $file"; status=1; continue; }
    while IFS='=' read -r key value; do
      value=${value#[\"\']}
      value=${value%[\"\']}
      # Una dirección de mail sin usuario, como la de Mailpit, no es un secreto.
      [[ $key == SMTP_URL && $value != *@* ]] && continue
      [[ ${#value} -ge 8 ]] || continue
      found=$(git grep --untracked -lF -f <(printf '%s\n' "$value"))
      case $? in
        0) echo "$key de $file aparece en: $found"; status=1 ;;
        1) ;;
        *) echo "No he podido buscar $key de $file"; status=1 ;;
      esac
    done < <(grep -E '^(APP_SECRET|TELEGRAM_BOT_TOKEN|SMTP_URL|POSTGRES_PASSWORD)=.' "$file")
  done < <(find . \( -name target -o -name node_modules -o -name .git \) -prune -o -name '*.env' -type f -print0)
  return $status
}

web() {
  if [[ ! -d web/node_modules || web/package-lock.json -nt web/node_modules/.package-lock.json ]]; then
    npm --prefix web ci || return 1
  fi
  # Solo tipos: no toca web/dist, que puede estar sirviendo ./start.sh.
  (cd web && npx --no-install tsc --noEmit)
}

database() {
  # Cada prueba crea su base temporal desde «postgres»; la de la aplicación no se toca.
  export DATABASE_URL=${TEST_DATABASE_URL:-postgres://wattmarea:wattmarea@localhost:5433/postgres}
  [[ -n ${TEST_DATABASE_URL:-} ]] && return 0
  podman compose up -d db || return 1
  local _
  for _ in {1..30}; do
    podman compose exec -T db pg_isready -q -h 127.0.0.1 -U wattmarea && return 0
    sleep 1
  done
  return 1
}

step web web & web_pid=$!
step scripts scripts || failed=1
step migraciones migrations || failed=1
step version version || failed=1
step secretos secrets || failed=1
step formato cargo fmt --check || failed=1
# Uno detrás de otro: comparten target/ y se bloquearían.
step clippy cargo clippy --all-targets -- -D warnings || failed=1
if [[ $mode == rapido ]]; then
  step pruebas cargo test --lib || failed=1
elif step base-de-datos database && step compilar cargo test --no-run; then
  step unitarias cargo test --lib & unit_pid=$!
  step integracion cargo test --bins --test '*' || failed=1
  wait "$unit_pid" || failed=1
else
  failed=1
fi
wait "$web_pid" || failed=1

((failed)) && { echo "Hay fallos."; exit 1; }
echo "Todo correcto ($mode)."
