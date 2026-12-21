# Third-Party Notices & Dependency License Inventory

## Project License
- **Primary Workspace License**: `AGPL-3.0-or-later` (required by direct linking with official Anki `26.11` `rslib`).
- **Upstream Anki Backend**: Pinned at tag `26.11` (`3bd448040c3dd432134fa2e0284dd9a703b0b726`, AGPL-3.0-or-later, NOT vendored in this repository).

## Locked ARM64 Crate Dependency Summary (440 packages)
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
| `MPL-2.0` | 6 |
| `BSD-3-Clause` | 6 |
| `MIT OR Apache-2.0 OR Zlib` | 5 |
| `Unlicense/MIT` | 4 |
| `Zlib` | 4 |

## Bundled Typography & Icons
- **Atkinson Hyperlegible Next v2.001** (`assets/fonts/atkinson-hyperlegible-next/*.ttf`): Copyright Braille Institute of America, Inc. Redistributed **unmodified** in accordance with the Braille Institute Font License (free commercial and non-commercial use without alteration or derivative font creation).
- **System Fallback Font**: `DejaVuSans.ttf` (Bitstream Vera / Arev permissive license), loaded from the target Linux system for extended Greek/math/Unicode coverage.
- **StudyOS Icons** (`assets/icons/*.svg`): 42 original project-owned 24x24 stroke SVG icons.

## Runtime Linux Packages (Not Committed to Git)
Bootable SBC images inject official Debian 12 (Bookworm) `arm64` packages at image-build time (`busybox-static`, `libjpeg-turbo-progs`, `alsa-utils`, `wpasupplicant`, `iw`, `dosfstools`, `dropbear-bin`, and their shared libraries) under their respective upstream Debian licenses.
