#!/usr/bin/env bash
set -euo pipefail
BASE="/home/omkar/Development_Projects/r36-ultra-x"
mkdir -p "$BASE/artifacts/cache/cargo"
exec docker run --rm \
  --cpus=4 \
  --memory=8g \
  --memory-swap=8g \
  --user "$(id -u):$(id -g)" \
  -e HOME=/tmp \
  -e RUSTUP_HOME=/opt/rustup \
  -e RUSTUP_TOOLCHAIN=1.99.0 \
  -e PROTOC=/usr/bin/protoc \
  -e CARGO_HOME=/workspace/artifacts/cache/cargo \
  -e CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
  -e CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++ \
  -e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
  -v "$BASE:/workspace" \
  -w /workspace/repo \
  ultrax-dev:g1 "$@"
