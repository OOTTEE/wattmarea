#!/usr/bin/env bash
# Checks that an image starts without privileges and with little memory, using an empty database it deletes at the end.
#   .github/test-image.sh IMAGE [X.Y.Z]
# ENGINE chooses another command compatible with docker.
set -euo pipefail
ENGINE=${ENGINE:-docker}
image=${1:?Usage: $0 IMAGE [X.Y.Z]}
expected=${2:-}
name=wattmarea-test-$$

clean() {
  "$ENGINE" rm -fv "$name-app" "$name-db" >/dev/null 2>&1 || true
  "$ENGINE" network rm "$name" >/dev/null 2>&1 || true
}
trap clean EXIT

"$ENGINE" network create "$name" >/dev/null
"$ENGINE" run -d --name "$name-db" --network "$name" -e POSTGRES_USER=wattmarea -e POSTGRES_PASSWORD=test \
  docker.io/library/postgres:17 >/dev/null
for _ in {1..60}; do
  "$ENGINE" exec "$name-db" pg_isready -q -h 127.0.0.1 -U wattmarea && break
  sleep 1
done

# Email points nowhere and there is no Telegram token: nothing leaves this machine.
"$ENGINE" run -d --name "$name-app" --network "$name" -p 127.0.0.1::8090 \
  --read-only --cap-drop ALL --security-opt no-new-privileges --user 10001:10001 --memory 200m \
  -e DATABASE_URL="postgres://wattmarea:test@$name-db:5432/wattmarea" \
  -e PUBLIC_URL=http://localhost -e APP_SECRET="$(openssl rand -hex 32)" \
  -e SMTP_URL=smtp://localhost:1025 -e MAIL_FROM=test@example.com "$image" >/dev/null
address=$("$ENGINE" port "$name-app" 8090/tcp | head -n 1)

for _ in {1..60}; do
  if curl -fsS -m 3 "http://$address/health" >/dev/null 2>&1; then
    curl -fsS -m 3 "http://$address/" | grep -qi '<!doctype html' || { echo "The web app does not load"; exit 1; }
    label=$("$ENGINE" image inspect --format '{{index .Config.Labels "org.opencontainers.image.version"}}' "$image")
    [[ -z $expected || $label == "$expected" ]] || { echo "The image says it is $label, not $expected"; exit 1; }
    echo "The image starts and responds"
    exit 0
  fi
  sleep 1
done
echo "The image does not respond:"
"$ENGINE" logs --tail 40 "$name-app"
exit 1
