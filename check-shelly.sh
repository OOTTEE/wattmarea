#!/usr/bin/env bash
# Comprueba la clave de Shelly sin mostrarla ni guardarla.
set -euo pipefail
read -rp "Servidor [shelly-21-eu.shelly.cloud]: " host
host=${host:-shelly-21-eu.shelly.cloud}
[[ $host =~ ^[a-z0-9.-]+\.shelly\.cloud$ ]] || { echo "El servidor debe terminar en .shelly.cloud" >&2; exit 1; }
read -rsp "Clave (no se ve al pegarla): " key; echo
key=${key//[[:space:]]/}
echo "Longitud: ${#key} caracteres"
# Por la entrada estándar, para que la clave no aparezca en la lista de procesos.
code=$(printf 'auth_key=%s' "$key" | curl -sS -m 20 -o /dev/null -w '%{http_code}' --data @- "https://$host/device/all_status")
case $code in
  200) echo "OK: la clave es válida en $host" ;;
  401) echo "Shelly no acepta la clave en $host" ;;
  *) echo "Respuesta inesperada: HTTP $code" ;;
esac
