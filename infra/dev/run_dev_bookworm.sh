#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
exec docker run --rm -i \
  --cpus=4 --memory=8g --memory-swap=8g \
  --user "$(id -u):$(id -g)" \
  -v "$ROOT:/workspace" \
  -e HOME=/tmp \
  -e RUSTUP_HOME=/opt/rustup \
  -e CARGO_HOME=/workspace/artifacts/cache/cargo_home \
  -e RUSTUP_TOOLCHAIN=1.99.0 \
  -e PROTOC=/usr/bin/protoc \
  -e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
  -e CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
  -e CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++ \
  -e AR_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ar \
  -w /workspace \
  ultrax-dev:g3-bookworm "$@"
