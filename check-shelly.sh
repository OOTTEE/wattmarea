#!/usr/bin/env bash
# Checks the Shelly key without showing or storing it.
set -euo pipefail
read -rp "Server [shelly-21-eu.shelly.cloud]: " host
host=${host:-shelly-21-eu.shelly.cloud}
[[ $host =~ ^[a-z0-9.-]+\.shelly\.cloud$ ]] || { echo "The server must end in .shelly.cloud" >&2; exit 1; }
read -rsp "Key (not shown when pasted): " key; echo
key=${key//[[:space:]]/}
echo "Length: ${#key} characters"
# Through standard input, so that the key doesn't appear in the process list.
code=$(printf 'auth_key=%s' "$key" | curl -sS -m 20 -o /dev/null -w '%{http_code}' --data @- "https://$host/device/all_status")
case $code in
  200) echo "OK: the key is valid on $host" ;;
  401) echo "Shelly does not accept the key on $host" ;;
  *) echo "Unexpected response: HTTP $code" ;;
esac
