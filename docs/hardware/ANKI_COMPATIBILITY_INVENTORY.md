# Anonymized Anki Structural Compatibility Inventory

- **Action ID**: `ACT-000006`
- **Date (UTC)**: `2026-12-12`
- **Method**: `scripts/anki_inventory_readonly.py` (WAL-safe private `0700` snapshot copy, `PRAGMA quick_check = ok`, zero source writes, zero credentials/tokens read, zero card text stored).

## 1. Local Desktop Anki (`net.ankiweb.Anki` Flatpak `26.08.1`, Schema v18)
- **Counts**: `6,763` notes, `9,176` cards, `2,206` revlog entries, `15` notetypes, `19` templates, `21` decks, `22.8 MB` DB (`wal_file_present: true`), `0` add-ons.
- **Template & Field Features**:
  - Cloze: `6,421` notes (~95%), `14` Cloze templates, `14` conditional templates.
  - Image Occlusion: `6` templates, `555` `.svg` refs, `2` `<canvas>` tags.
  - Interactive JS/Buttons: `8` templates with `<script>` (`38` `<script>`, `33` `<button>` tags — collapsible hint/extra toggles).
  - Type-in-answer: `2` templates (`{{type:}}`).
  - HTML tables: `78` notes; MathJax/LaTeX: `0` notes; Remote image refs: `1`.
  - Image refs: `22,490` `.jpg`, `18,417` `.png`, `555` `.svg`, `261` `.jpeg`, `77` `.gif`, `21` extensionless.

## 2. AnKing V12 Package (`AnKingV12.apkg`, 3.76 GB, Schema v11)
- **Counts**: `28,523` notes, `35,890` cards, `74` decks, `2` notetypes, `2` templates, `16,376` media files (`3.75 GB` total media).
- **Template & Field Features**:
  - Cloze: `28,522` notes (99.99%), `2` conditional templates, `2` JS templates (`32` `<script>`, `23` `<button>` tags), CSS custom properties (`var(--...)`).
  - HTML tables: `433` notes; MathJax: `1` note; Remote image refs: `30`.
  - Audio: `36` `.mp3` refs (`32` `.mp3` files, `28.6 MB`).
  - Image formats: `11,851` `.jpg` (`1.85 GB`), `4,121` `.png` (`1.80 GB`), `343` `.jpeg` (`63.8 MB`), `18` `.gif`, `1` `.svg`, `1` `.webp`, plus `8` non-standard extensions (`.php`, `.ashx`, `.aspx`, `.cfm`).
  - **Critical Image Dimension Finding (`R06`, `R18`)**: In a 300-image sample, **135 images (45%) exceed `1024x768`**, with dimensions up to **`8640 x 5227` px** (~180.6 MiB raw RGBA if decoded naively!).

## 3. Architectural Implications for Phase 1 Renderer & Media Engine
1. **Mandatory Streaming Downsample-on-Decode (`R06`, `R18`)**: Never decode full-resolution `8640x5227` images into RAM; cap decoded buffers to screen bounds (`<=1024x768`, `<=3 MiB` RGBA) with bounded byte-budget LRU caching.
2. **Magic-Byte Format Sniffing**: Do not trust media filename extensions (`.php`/`.ashx`/extensionless images exist in real decks); sniff magic bytes for PNG, JPEG, GIF, WebP, SVG, and MP3/Opus/Vorbis/WAV/AAC.
3. **First-Class Cloze, Image Occlusion (SVG), Tables & Collapsible Hint Toggles**: Must be native in `crates/render` without a Chromium browser (`R02`).
4. **Remote Resource Blocking**: Block the `30` remote `http(s)` image refs by default (`R13`), showing an explicit non-silent placeholder (`R05`).
