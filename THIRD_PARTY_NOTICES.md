# Third-Party Notices & Dependency License Inventory

## Project License
- **Primary Workspace License**: `AGPL-3.0-or-later` (required by direct linking with official Anki `26.11` `rslib`).
- **Upstream Anki Backend**: Pinned at tag `26.11` (`3bd448040c3dd432134fa2e0284dd9a703b0b726`, AGPL-3.0-or-later, NOT vendored in this repository).

## Complete Locked ARM64 Crate Dependency Summary (440 packages, 36 raw SPDX expressions, 0 omitted)
Generated directly from `cargo metadata --locked --format-version 1 --filter-platform aarch64-unknown-linux-gnu` (0 packages missing license metadata):

| Raw SPDX License Expression | Package Count |
|---|---|
| `MIT OR Apache-2.0` | 188 |
| `MIT` | 91 |
| `Apache-2.0 OR MIT` | 26 |
| `MIT/Apache-2.0` | 26 |
| `AGPL-3.0-or-later` | 18 |
| `Unicode-3.0` | 18 |
| `Apache-2.0` | 7 |
| `BSD-3-Clause` | 6 |
| `MPL-2.0` | 6 |
| `MIT OR Apache-2.0 OR Zlib` | 5 |
| `Apache-2.0 OR ISC OR MIT` | 4 |
| `Unlicense/MIT` | 4 |
| `Zlib` | 4 |
| `(MIT OR Apache-2.0) AND Unicode-3.0` | 3 |
| `Apache-2.0/MIT` | 3 |
| `Unlicense OR MIT` | 3 |
| `Zlib OR Apache-2.0 OR MIT` | 3 |
| `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 2 |
| `BSD-2-Clause` | 2 |
| `BSD-3-Clause OR Apache-2.0` | 2 |
| `BSD-3-Clause OR MIT OR Apache-2.0` | 2 |
| `ISC` | 2 |
| `MIT OR Zlib OR Apache-2.0` | 2 |
| `(Apache-2.0 OR MIT) AND BSD-3-Clause` | 1 |
| `0BSD OR MIT OR Apache-2.0` | 1 |
| `Apache-2.0 / MIT` | 1 |
| `Apache-2.0 / MIT / MPL-2.0` | 1 |
| `Apache-2.0 AND ISC` | 1 |
| `Apache-2.0 OR BSL-1.0` | 1 |
| `Apache-2.0 OR GPL-2.0-only` | 1 |
| `BSD-3-Clause AND BSD-2-Clause` | 1 |
| `CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception` | 1 |
| `CC0-1.0 OR MIT-0 OR Apache-2.0` | 1 |
| `CDLA-Permissive-2.0` | 1 |
| `LGPL-3.0-or-later OR MPL-2.0` | 1 |
| `MIT AND BSD-3-Clause` | 1 |
| **Total** | **440** |

## Bundled Typography & Icons
- **Atkinson Hyperlegible Next v2.001** (`assets/fonts/atkinson-hyperlegible-next/*.ttf`): Copyright Braille Institute of America, Inc. Redistributed **unmodified** in accordance with the Braille Institute Font License (free commercial and non-commercial use without alteration or derivative font creation).
- **System Fallback Font**: `DejaVuSans.ttf` (`fonts-dejavu-core`, Bitstream Vera / Arev permissive license), installed into P2 at image-build time for extended Greek/math/Unicode coverage.
- **StudyOS Icons** (`assets/icons/*.svg`): 42 original project-owned 24x24 stroke SVG icons.

## Runtime Linux Packages (Not Committed to Git)
Bootable SBC images inject 22 SHA-256-verified official Debian 12 (Bookworm) `arm64`/`all` packages at image-build time (`busybox-static`, `libjpeg-turbo-progs`, `alsa-utils`, `wpasupplicant`, `iw`, `dosfstools`, `dropbear-bin`, `fonts-dejavu-core`, and their shared libraries) under their respective upstream Debian licenses.
