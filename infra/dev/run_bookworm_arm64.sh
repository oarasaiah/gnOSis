#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
exec docker run --rm \
  --cpus=4 \
  --memory=8g \
  --memory-swap=8g \
  --user "$(id -u):$(id -g)" \
  -v "$ROOT:/workspace" \
  -e CARGO_TARGET_DIR=/workspace/artifacts/cache/ws_target_bookworm \
  ultrax-dev:bookworm-arm64 "$@"
