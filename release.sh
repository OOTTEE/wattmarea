#!/usr/bin/env bash
# Prepara una versión: sube el número, cierra los cambios, y crea el commit y la etiqueta.
#   ./release.sh patch|minor|major
# No sube nada: al terminar dice cómo publicarla o deshacerla.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

fail() { echo "$*" >&2; exit 1; }

current=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
[[ $current =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)$ ]] || fail "No entiendo la versión de Cargo.toml: $current"
major=${BASH_REMATCH[1]} minor=${BASH_REMATCH[2]} patch=${BASH_REMATCH[3]}
case ${1:-} in
  patch) next=$major.$minor.$((patch + 1)) ;;
  minor) next=$major.$((minor + 1)).0 ;;
  major) next=$((major + 1)).0.0 ;;
  *) fail "Uso: $0 patch|minor|major (ahora $current)" ;;
esac

# El commit y la etiqueta son públicos, y llevan el mail de quien los crea.
[[ $(git var GIT_COMMITTER_IDENT) == *@users.noreply.github.com\>* && $(git var GIT_AUTHOR_IDENT) == *@users.noreply.github.com\>* ]] ||
  fail "Git usaría un mail personal. Pon el de GitHub: git config user.email ID+USUARIO@users.noreply.github.com"
[[ $(git branch --show-current) == main ]] || fail "Las versiones salen de main."
[[ -z $(git status --porcelain) ]] || fail "Hay cambios sin commit."
git fetch -q --tags origin main
git merge-base --is-ancestor origin/main HEAD || fail "GitHub tiene cambios que faltan aquí."
if git rev-parse -q --verify "refs/tags/v$next" >/dev/null; then fail "La etiqueta v$next ya existe."; fi
git rev-parse -q --verify "refs/tags/v$current" >/dev/null || fail "Falta la etiqueta v$current de la versión actual."

pending=$(awk '/^## \[/ { inside = /^## \[Sin publicar\]/; next } /^\[/ { inside = 0 } inside && /^- /' CHANGELOG.md)
[[ -n $pending ]] || fail "No hay cambios en «Sin publicar», en CHANGELOG.md."

# Si algo falla a partir de aquí, los ficheros vuelven a como estaban: no había cambios sin commit.
undo() {
  trap - ERR INT TERM
  git checkout -q HEAD -- Cargo.toml Cargo.lock CHANGELOG.md
  fail "No se ha creado la versión: todo queda como estaba."
}
trap undo ERR INT TERM

echo "==> $current → $next"
sed -i "0,/^version = \"$current\"\$/s//version = \"$next\"/" Cargo.toml
cargo update --quiet --offline --workspace
repo=https://github.com/OOTTEE/wattmarea
sed -i \
  -e "s|^## \[Sin publicar\]\$|&\n\n## [$next] - $(date +%F)|" \
  -e "s|^\[Sin publicar\]: .*|[Sin publicar]: $repo/compare/v$next...HEAD\n[$next]: $repo/compare/v$current...v$next|" \
  CHANGELOG.md

./check.sh
git add Cargo.toml Cargo.lock CHANGELOG.md
git commit -q -m "Versión $next"
trap - ERR INT TERM
git tag -a "v$next" -m "Wattmarea $next"

echo "==> Lista: v$next, solo en este equipo"
echo "    Publicar: git push --atomic origin main v$next"
echo "    Deshacer: git tag -d v$next && git reset --keep HEAD~1"
