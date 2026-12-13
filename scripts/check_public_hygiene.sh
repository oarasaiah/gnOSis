#!/usr/bin/env bash
set -euo pipefail
REPO="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO"
echo "=== PUBLIC REPO HYGIENE & SECRET SCAN ==="
if git grep -nE 'BEGIN (RSA|OPENSSH|EC|PGP|PRIVATE)|ghp_|gho_|github_pat_|tskey-|AKIA[0-9A-Z]{16}' -- ':!scripts/check_public_hygiene.sh' ':!docs/governance/PUBLIC_REPO_SECURITY_AUDIT.md'; then
  echo "FAIL: Potential secret pattern detected!" >&2
  exit 1
fi
if [ ! -f LICENSE ] || [ ! -f THIRD_PARTY_NOTICES.md ]; then
  echo "FAIL: Missing LICENSE or THIRD_PARTY_NOTICES.md" >&2
  exit 1
fi
echo "check_public_hygiene: PASS"
