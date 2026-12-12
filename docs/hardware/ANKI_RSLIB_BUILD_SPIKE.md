# Anki 26.11 `rslib` Build & Cross-Compilation Feasibility Spike

- **Experiment ID**: `EXP-000002`
- **Upstream Pin**: `ankitects/anki` tag `26.11` (`3bd448040c3dd432134fa2e0284dd9a703b0b726`), `AGPL-3.0-or-later`
- **Environment**: `ultrax-dev:g1` (`rustc 1.99.0`, `--cpus=4 --memory=8g`, `CARGO_TARGET_DIR=/workspace/artifacts/cache/anki_target`)

## Measured Build Attempts & Findings

1. **Attempt 1 (`cargo check -p anki --no-default-features --features rustls`) — Failed in 0.08s**:
   - **Cause**: `upstream/anki/rust-toolchain.toml` requests optional component `rust-analyzer`, causing `rustup` to attempt writing to read-only `/opt/rustup/tmp`.
   - **Fix**: Set `RUSTUP_TOOLCHAIN=1.99.0` in `infra/dev/run_dev.sh`.
2. **Attempt 2 (with `RUSTUP_TOOLCHAIN=1.99.0`) — Failed at `anki_proto` build script in 1m06s**:
   - **Cause**: `prost-build` required explicit `PROTOC=/usr/bin/protoc`.
   - **Fix**: Export `PROTOC=/usr/bin/protoc` in `infra/dev/run_dev.sh`.
3. **Attempt 3 (with `RUSTUP_TOOLCHAIN=1.99.0` + `PROTOC=/usr/bin/protoc`) — `anki_proto` PASSED; failed at `anki_i18n` in 26.5s**:
   - **Cause**: `rslib/i18n/gather.rs:78` panics (`NotFound`) because `upstream/anki/ftl/repo` (the `anki-core-i18n` translations checkout) is not populated in a shallow clone without submodules/i18n fetch.
   - **Next Action**: Fetch pinned `anki-core-i18n` translations (or verify English-only `ftl/repo` stub) in the next G1 iteration, then complete both `x86_64` and `aarch64-unknown-linux-gnu` `cargo check` and `cargo build --release`.

## Architectural Takeaway
Direct Rust linkage against `anki` (`rslib`) with `--features rustls` is highly viable inside `ultrax-dev:g1` once the two build prerequisites (`PROTOC` + `ftl/repo` i18n assets) are wired cleanly into our reproducible build recipe.

## Resolution & Cross-Compilation Verification (`EXP-000003` — PASSED)
- Initialized pinned i18n submodules in `upstream/anki`:
  - `ftl/core-repo` -> `63a316b9c2ef7590104b20d1cc595a214aae5d49`
  - `ftl/qt-repo` -> `5f3558dab71781816a7013efb11bb72b66cb9452`
- **Native `x86_64`**: `cargo check -p anki --no-default-features --features rustls` -> **PASSED in 19.24s**.
- **ARM64 Cross-Compile (`aarch64-unknown-linux-gnu`)**: `cargo check -p anki --target aarch64-unknown-linux-gnu --no-default-features --features rustls` -> **PASSED in 43.54s** (including `rusqlite 0.41.1`, `zstd-safe 8.2.0`, `anki_proto`, `anki_i18n`, `fsrs 6.6.2`).
