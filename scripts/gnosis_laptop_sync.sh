#!/usr/bin/env bash
# gnOSis Direct-to-Laptop Offline Anki Sync Server Helper
# Launches Desktop Anki's built-in official sync server locally so gnOSis can sync
# over USB-C (10.66.0.2:8080) or local Wi-Fi (<LAN-IP>:8080) with zero cloud or NAS required.

set -euo pipefail

SYNC_USER="gnosis"
SYNC_PORT="8080"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --user) SYNC_USER="$2"; shift 2 ;;
    --port) SYNC_PORT="$2"; shift 2 ;;
    -h|--help)
      echo "Usage: $0 [--user <username>] [--port <8080>]"
      echo "Starts Desktop Anki's built-in official sync server for offline gnOSis syncing."
      exit 0
      ;;
    *) echo "Unknown argument: $1" >&2; exit 1 ;;
  esac
done

# Detect Desktop Anki (native binary or Flatpak)
ANKI_CMD=()
if command -v anki >/dev/null 2>&1; then
  ANKI_CMD=(anki --syncserver)
elif command -v flatpak >/dev/null 2>&1 && flatpak info net.ankiweb.Anki >/dev/null 2>&1; then
  ANKI_CMD=(flatpak run --share=network net.ankiweb.Anki --syncserver)
else
  echo "ERROR: Desktop Anki not found on PATH or via Flatpak (net.ankiweb.Anki)." >&2
  echo "Install Desktop Anki 23.10+ and re-run this script." >&2
  exit 1
fi

echo "=== gnOSis Offline Laptop Anki Sync Server ==="
read -rsp "Enter a local sync password for user '${SYNC_USER}' (not echoed): " SYNC_PASS
echo ""
if [[ -z "${SYNC_PASS}" ]]; then
  echo "ERROR: Password cannot be empty." >&2
  exit 1
fi

LAN_IP="$(hostname -I 2>/dev/null | awk '{print $1}' || true)"
echo ""
echo "Starting official Desktop Anki sync server on 0.0.0.0:${SYNC_PORT}..."
echo "  1. On gnOSis -> Settings -> Anki & Study -> Sync server:"
echo "       - Over USB-C: choose 'USB-C Laptop (10.66.0.2:8080)'"
if [[ -n "${LAN_IP}" ]]; then
  echo "       - Over Wi-Fi: choose Custom URL -> http://${LAN_IP}:${SYNC_PORT}/"
fi
echo "  2. Sign in on gnOSis with user '${SYNC_USER}' and the password you just entered."
echo "  3. In Desktop Anki -> Preferences -> Syncing -> Self-hosted sync server:"
echo "       - Set URL to http://127.0.0.1:${SYNC_PORT}/ and click Sync."
echo ""
echo "Press Ctrl+C to stop the local sync server."
echo ""

if [[ "${ANKI_CMD[0]}" == "flatpak" ]]; then
  exec flatpak run --share=network \
    --env="SYNC_USER1=${SYNC_USER}:${SYNC_PASS}" \
    --env="SYNC_HOST=0.0.0.0" \
    --env="SYNC_PORT=${SYNC_PORT}" \
    net.ankiweb.Anki --syncserver
else
  exec env \
    "SYNC_USER1=${SYNC_USER}:${SYNC_PASS}" \
    "SYNC_HOST=0.0.0.0" \
    "SYNC_PORT=${SYNC_PORT}" \
    anki --syncserver
fi
