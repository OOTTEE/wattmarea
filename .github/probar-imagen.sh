#!/usr/bin/env bash
# Comprueba que una imagen arranca sin permisos y con poca memoria, con una base vacía que borra al terminar.
#   .github/probar-imagen.sh IMAGEN [X.Y.Z]
# Con podman: MOTOR=podman .github/probar-imagen.sh ...
set -euo pipefail
MOTOR=${MOTOR:-docker}
image=${1:?Uso: $0 IMAGEN [X.Y.Z]}
expected=${2:-}
name=wattmarea-prueba-$$

clean() {
  "$MOTOR" rm -fv "$name-app" "$name-db" >/dev/null 2>&1 || true
  "$MOTOR" network rm "$name" >/dev/null 2>&1 || true
}
trap clean EXIT

"$MOTOR" network create "$name" >/dev/null
"$MOTOR" run -d --name "$name-db" --network "$name" -e POSTGRES_USER=wattmarea -e POSTGRES_PASSWORD=prueba \
  docker.io/library/postgres:17 >/dev/null
for _ in {1..60}; do
  "$MOTOR" exec "$name-db" pg_isready -q -h 127.0.0.1 -U wattmarea && break
  sleep 1
done

# El mail apunta a ningún sitio y no hay clave de Telegram: no sale nada de aquí.
"$MOTOR" run -d --name "$name-app" --network "$name" -p 127.0.0.1::8090 \
  --read-only --cap-drop ALL --security-opt no-new-privileges --user 10001:10001 --memory 200m \
  -e DATABASE_URL="postgres://wattmarea:prueba@$name-db:5432/wattmarea" \
  -e PUBLIC_URL=http://localhost -e APP_SECRET="$(openssl rand -hex 32)" \
  -e SMTP_URL=smtp://localhost:1025 -e MAIL_FROM=prueba@example.com "$image" >/dev/null
address=$("$MOTOR" port "$name-app" 8090/tcp | head -n 1)

for _ in {1..60}; do
  if curl -fsS -m 3 "http://$address/health" >/dev/null 2>&1; then
    curl -fsS -m 3 "http://$address/" | grep -qi '<!doctype html' || { echo "La web no carga"; exit 1; }
    label=$("$MOTOR" image inspect --format '{{index .Config.Labels "org.opencontainers.image.version"}}' "$image")
    [[ -z $expected || $label == "$expected" ]] || { echo "La imagen dice ser $label y no $expected"; exit 1; }
    echo "La imagen arranca y responde"
    exit 0
  fi
  sleep 1
done
echo "La imagen no responde:"
"$MOTOR" logs --tail 40 "$name-app"
exit 1
