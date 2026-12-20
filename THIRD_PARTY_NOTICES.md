# Third-Party Notices & License Attribution

This project (`r36-ultra-x-study-os`) is licensed under the **GNU Affero General Public License v3.0 or later (AGPL-3.0-or-later)**; see [`LICENSE`](LICENSE).

## Ownership & Component Boundaries
1. **Original Project Source (`crates/`, `scripts/`, `infra/`, `docs/`, `ledger/`, `handoff/`)**: Authored for `r36-ultra-x-study-os` and released under AGPL-3.0-or-later.
2. **Upstream Anki `26.11` Rust Backend (`rslib`, NOT vendored in this repository)**: Pinned at commit `3bd44804` (`anki` tag `26.11`) with i18n submodules `ftl/core-repo` (`63a316b9`) and `ftl/qt-repo` (`5f3558da`). Licensed under **AGPL-3.0-or-later** (with BSD-3-Clause portions per Anki `LICENSE` / `CONTRIBUTORS`).
3. **Rust Crate Dependency Audit (`aarch64-unknown-linux-gnu`, `Cargo.lock`)**:
   - Audited via `cargo metadata --locked --filter-platform aarch64-unknown-linux-gnu`: **0 unspecified or AGPL-3.0-incompatible crates**.
   - Distribution: `MIT OR Apache-2.0` (229), `MIT` (78), `Unicode-3.0` (18), `Apache-2.0` (7), `Unlicense/MIT` (7), `Zlib` (4), `BSD-3-Clause` (4), `Apache-2.0 OR ISC OR MIT` (4), `MPL-2.0` (3), plus compatible BSD-2-Clause, ISC, 0BSD, CC0-1.0, LGPL-3.0-or-later, CDLA-Permissive-2.0, and dual-licensed crates.
   - Notable crates: `cosmic-text` (MIT OR Apache-2.0), `ring` (ISC / MIT / OpenSSL-style), `image` / `png` / `zune-jpeg` (MIT OR Apache-2.0).
4. **DejaVu Fonts (`DejaVuSans.ttf`)**:
   - Not vendored in this repository; loaded from system/firmware font paths.
   - Licensed under the **Bitstream Vera Fonts License**, **Arev Fonts License**, and **Public Domain** (freely redistributable with copyright/license notice when packaged into future firmware images).
5. **`libjpeg-turbo` (`djpeg`, `jpegtran`, `libturbojpeg.so.0`)**:
   - Runtime system/container dependency (not vendored).
   - Licensed under **IJG License**, **Modified (3-clause) BSD License**, and **zlib License**.
6. **Hardware Device Tree References (`arkos4clone` commit `e00ef420`)**:
   - Referenced externally for static DTB inspection (`rk3326-r36ultrax-linux.dtb`, Linux kernel **GPL-2.0**).
   - **Zero proprietary firmware blobs, stock SD images, or personal study decks are committed to this repository.**
7. **Atkinson Hyperlegible Next (`assets/fonts/atkinson-hyperlegible-next/*.ttf`, v2.001)**:
   - Copyright (c) 2020, 2024 Braille Institute of America, Inc., a 501(c)(3) Charitable Organization.
   - Provided by Braille Institute of America, Inc. for use, **without derivatives or alteration**, to the public free of charge for all non-commercial and commercial work (`https://www.BrailleInstitute.org/`).
   - Bundled as unmodified static TTF files (`Regular`, `RegularItalic`, `SemiBold`, `Bold`) distinct from the AGPL-3.0-or-later project source code.
