#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT/handoff"
sha256sum -c SHA256SUMS
echo "verify_handoff: ALL OK"
