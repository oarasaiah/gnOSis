#!/usr/bin/env python3
"""Strictly read-only, WAL-safe Anki collection / .apkg structural inventory tool.
- Never modifies source Anki files, sync settings, or media.
- Never reads prefs21.db, sync tokens, hkey, or credentials.
- Outputs ONLY anonymized structural telemetry (zero card text, zero note/deck names).
"""
import argparse, collections, json, os, pathlib, re, shutil, sqlite3, struct, sys, tempfile, zipfile

HTML_TAG_RE = re.compile(r"<([a-zA-Z][a-zA-Z0-9-]*)\b")
SOUND_RE = re.compile(r"\[sound:([^\]]+)\]")
IMG_SRC_RE = re.compile(r"<img[^>]+src=[\"']([^\"']+)[\"']", re.IGNORECASE)

def extract_pb_utf8_strings(blob: bytes):
    """Minimal stdlib protobuf wire-format scanner for length-delimited UTF-8 strings."""
    out = []
    i = 0
    n = len(blob)
    while i < n:
        # read varint key
        key = 0
        shift = 0
        while i < n:
            b = blob[i]; i += 1
            key |= (b & 0x7F) << shift
            if not (b & 0x80):
                break
            shift += 7
        wire = key & 0x07
        if wire == 0:  # varint
            while i < n and (blob[i] & 0x80):
                i += 1
            i += 1
        elif wire == 1:  # 64-bit
            i += 8
        elif wire == 2:  # length-delimited
            length = 0
            shift = 0
            while i < n:
                b = blob[i]; i += 1
                length |= (b & 0x7F) << shift
                if not (b & 0x80):
                    break
                shift += 7
            if i + length > n:
                break
            chunk = blob[i:i + length]
            i += length
            try:
                s = chunk.decode("utf-8")
                if len(s) >= 2 and all(ord(c) >= 9 for c in s):
                    out.append(s)
            except UnicodeDecodeError:
                pass
        elif wire == 5:  # 32-bit
            i += 4
        else:
            break
    return out

def parse_image_dims(ext: str, hdr: bytes):
    """Parse width/height from image header bytes (PNG/GIF/WebP/JPEG)."""
    try:
        if ext == ".png" and len(hdr) >= 24 and hdr[:8] == b"\x89PNG\r\n\x1a\n":
            w, h = struct.unpack(">II", hdr[16:24])
            return (w, h)
        if ext == ".gif" and len(hdr) >= 10 and hdr[:6] in (b"GIF87a", b"GIF89a"):
            w, h = struct.unpack("<HH", hdr[6:10])
            return (w, h)
        if ext == ".webp" and len(hdr) >= 30 and hdr[:4] == b"RIFF" and hdr[8:12] == b"WEBP":
            chunk = hdr[12:16]
            if chunk == b"VP8X" and len(hdr) >= 30:
                w = 1 + int.from_bytes(hdr[24:27], "little")
                h = 1 + int.from_bytes(hdr[27:30], "little")
                return (w, h)
            if chunk == b"VP8 " and len(hdr) >= 30:
                w, h = struct.unpack("<HH", hdr[26:30])
                return (w & 0x3FFF, h & 0x3FFF)
        if ext in (".jpg", ".jpeg") and len(hdr) >= 4 and hdr[:2] == b"\xff\xd8":
            i = 2
            while i + 9 < len(hdr):
                if hdr[i] != 0xFF:
                    break
                marker = hdr[i + 1]
                if marker in (0xC0, 0xC1, 0xC2):
                    h, w = struct.unpack(">HH", hdr[i + 5:i + 9])
                    return (w, h)
                if marker in (0xD8, 0xD9, 0x01) or (0xD0 <= marker <= 0xD7):
                    i += 2
                else:
                    seglen = struct.unpack(">H", hdr[i + 2:i + 4])[0]
                    if seglen < 2:
                        break
                    i += 2 + seglen
    except Exception:
        pass
    return None

def scan_template_text(combined: str, template_features: collections.Counter, html_tags: collections.Counter):
    for tag in HTML_TAG_RE.findall(combined):
        html_tags[tag.lower()] += 1
    low = combined.lower()
    if "<script" in low:
        template_features["template_javascript"] += 1
    if "{{cloze:" in combined:
        template_features["template_cloze"] += 1
    if "{{type:" in combined:
        template_features["template_type_answer"] += 1
    if "{{#" in combined or "{{^" in combined:
        template_features["template_conditional"] += 1
    if "image-occlusion" in low or "io-" in low or "anki-occlusion" in low:
        template_features["template_image_occlusion"] += 1
    if "@font-face" in low:
        template_features["css_font_face"] += 1
    if "display: flex" in low or "display:flex" in low:
        template_features["css_flexbox"] += 1
    if "display: grid" in low or "display:grid" in low:
        template_features["css_grid"] += 1
    if "@media" in low:
        template_features["css_media_query"] += 1
    if "--" in combined and "var(" in low:
        template_features["css_custom_properties"] += 1

def analyze_sqlite_snapshot(db_path: pathlib.Path, media_summary=None):
    # Open private snapshot copy cleanly (replays WAL if present on the private copy only)
    conn = sqlite3.connect(str(db_path))
    conn.create_collation("unicase", lambda a, b: (a.lower() > b.lower()) - (a.lower() < b.lower()))
    cur = conn.cursor()
    integrity = cur.execute("PRAGMA quick_check").fetchone()[0]

    tables = {r[0] for r in cur.execute("SELECT name FROM sqlite_master WHERE type='table'")}
    col_row = cur.execute("SELECT ver, models, decks FROM col LIMIT 1").fetchone()
    schema_ver = col_row[0] if col_row else None

    note_count = cur.execute("SELECT COUNT(*) FROM notes").fetchone()[0] if "notes" in tables else 0
    card_count = cur.execute("SELECT COUNT(*) FROM cards").fetchone()[0] if "cards" in tables else 0
    revlog_count = cur.execute("SELECT COUNT(*) FROM revlog").fetchone()[0] if "revlog" in tables else 0

    template_features = collections.Counter()
    html_tags = collections.Counter()

    models_json = json.loads(col_row[1]) if (col_row and col_row[1]) else {}
    decks_json = json.loads(col_row[2]) if (col_row and col_row[2]) else {}
    notetype_count = len(models_json)
    deck_count = len(decks_json)
    template_count = 0

    # Legacy schema (v11-v16)
    for m in models_json.values():
        css = m.get("css", "") or ""
        scan_template_text(css, template_features, html_tags)
        if m.get("type") == 1:
            template_features["model_type_cloze"] += 1
        for tmpl in m.get("tmpls", []):
            template_count += 1
            combined = (tmpl.get("qfmt", "") or "") + "\n" + (tmpl.get("afmt", "") or "")
            scan_template_text(combined, template_features, html_tags)

    # Modern schema (v17-v18: normalized notetypes/templates/decks tables)
    if "notetypes" in tables:
        nt_rows = cur.execute("SELECT config FROM notetypes").fetchall()
        if nt_rows:
            notetype_count = len(nt_rows)
            for (cfg,) in nt_rows:
                if isinstance(cfg, (bytes, bytearray)):
                    for s in extract_pb_utf8_strings(cfg):
                        scan_template_text(s, template_features, html_tags)
    if "templates" in tables:
        t_rows = cur.execute("SELECT config FROM templates").fetchall()
        if t_rows:
            template_count = len(t_rows)
            for (cfg,) in t_rows:
                if isinstance(cfg, (bytes, bytearray)):
                    for s in extract_pb_utf8_strings(cfg):
                        scan_template_text(s, template_features, html_tags)
    if "decks" in tables:
        d_cnt = cur.execute("SELECT COUNT(*) FROM decks").fetchone()[0]
        if d_cnt:
            deck_count = d_cnt

    # Scan note fields strictly for structural feature markers (zero text stored/output)
    field_features = collections.Counter()
    sound_exts = collections.Counter()
    img_exts = collections.Counter()
    if "notes" in tables:
        for (flds,) in cur.execute("SELECT flds FROM notes"):
            if not flds:
                continue
            if "\\(" in flds or "\\[" in flds or "<anki-mathjax" in flds:
                field_features["notes_with_mathjax"] += 1
            if "[latex]" in flds or "[$]" in flds or "[$$]" in flds:
                field_features["notes_with_legacy_latex"] += 1
            if "{{c" in flds:
                field_features["notes_with_cloze_markup"] += 1
            low = flds.lower()
            if "<table" in low:
                field_features["notes_with_html_table"] += 1
            if "<svg" in low:
                field_features["notes_with_inline_svg"] += 1
            if "<script" in low:
                field_features["notes_with_inline_script"] += 1
            if "<video" in low or "<audio" in low:
                field_features["notes_with_html5_media"] += 1
            for s in SOUND_RE.findall(flds):
                ext = pathlib.Path(s).suffix.lower() or "(none)"
                sound_exts[ext] += 1
            for img in IMG_SRC_RE.findall(flds):
                if img.startswith("http://") or img.startswith("https://"):
                    field_features["remote_image_refs"] += 1
                else:
                    ext = pathlib.Path(img).suffix.lower() or "(none)"
                    img_exts[ext] += 1

    conn.close()
    return {
        "sqlite_quick_check": integrity,
        "schema_version": schema_ver,
        "counts": {
            "notes": note_count,
            "cards": card_count,
            "revlog": revlog_count,
            "notetypes": notetype_count,
            "templates": template_count,
            "decks": deck_count,
        },
        "template_features": dict(template_features),
        "field_features": dict(field_features),
        "top_template_html_tags": dict(html_tags.most_common(20)),
        "sound_ref_extensions": dict(sound_exts.most_common()),
        "image_ref_extensions": dict(img_exts.most_common()),
        "media_summary": media_summary or {},
    }

def summarize_media_dir(media_dir: pathlib.Path, max_dim_samples: int = 500):
    ext_counts = collections.Counter()
    ext_bytes = collections.Counter()
    max_w = max_h = sampled = over_1024 = 0
    if media_dir.exists():
        for entry in os.scandir(media_dir):
            if not entry.is_file():
                continue
            ext = pathlib.Path(entry.name).suffix.lower() or "(none)"
            sz = entry.stat().st_size
            ext_counts[ext] += 1
            ext_bytes[ext] += sz
            if sampled < max_dim_samples and ext in (".png", ".jpg", ".jpeg", ".gif", ".webp"):
                try:
                    with open(entry.path, "rb") as f:
                        hdr = f.read(4096)
                    dims = parse_image_dims(ext, hdr)
                    if dims:
                        sampled += 1
                        max_w = max(max_w, dims[0])
                        max_h = max(max_h, dims[1])
                        if dims[0] > 1024 or dims[1] > 768:
                            over_1024 += 1
                except Exception:
                    pass
    return {
        "total_files": sum(ext_counts.values()),
        "total_bytes": sum(ext_bytes.values()),
        "by_ext_count": dict(ext_counts.most_common(15)),
        "by_ext_bytes": dict(ext_bytes.most_common(15)),
        "image_dim_sample": {"sampled": sampled, "max_w": max_w, "max_h": max_h, "exceeds_1024x768": over_1024},
    }

def inspect_collection(db_path: pathlib.Path, media_dir: pathlib.Path = None):
    td = tempfile.mkdtemp(prefix="anki_wal_snap_")
    os.chmod(td, 0o700)
    try:
        tdp = pathlib.Path(td)
        dst = tdp / db_path.name
        shutil.copy2(db_path, dst)
        wal_copied = False
        for suffix in ("-wal", "-shm"):
            comp = db_path.parent / (db_path.name + suffix)
            if comp.exists():
                shutil.copy2(comp, tdp / (db_path.name + suffix))
                if suffix == "-wal":
                    wal_copied = True
        media_summary = summarize_media_dir(media_dir) if media_dir else {}
        res = analyze_sqlite_snapshot(dst, media_summary=media_summary)
        res["source_kind"] = "collection_wal_safe_snapshot"
        res["wal_file_present"] = wal_copied
        res["db_size_bytes"] = db_path.stat().st_size
        return res
    finally:
        shutil.rmtree(td, ignore_errors=True)

def inspect_apkg(apkg_path: pathlib.Path, max_dim_samples: int = 300):
    td = tempfile.mkdtemp(prefix="anki_apkg_snap_")
    os.chmod(td, 0o700)
    try:
        tdp = pathlib.Path(td)
        with zipfile.ZipFile(apkg_path, "r") as zf:
            names = set(zf.namelist())
            db_name = next((n for n in ("collection.anki21", "collection.anki2") if n in names), None)
            if not db_name:
                raise RuntimeError(f"No supported SQLite DB in {apkg_path.name}")
            db_out = tdp / db_name
            with zf.open(db_name) as src, open(db_out, "wb") as dst:
                shutil.copyfileobj(src, dst)

            ext_counts = collections.Counter()
            ext_bytes = collections.Counter()
            max_w = max_h = sampled = over_1024 = 0
            if "media" in names:
                raw_media = zf.read("media")
                try:
                    mmap = json.loads(raw_media.decode("utf-8"))
                    for k, fname in mmap.items():
                        if k in names:
                            ext = pathlib.Path(fname).suffix.lower() or "(none)"
                            sz = zf.getinfo(k).file_size
                            ext_counts[ext] += 1
                            ext_bytes[ext] += sz
                            if sampled < max_dim_samples and ext in (".png", ".jpg", ".jpeg", ".gif", ".webp"):
                                try:
                                    with zf.open(k) as mf:
                                        hdr = mf.read(4096)
                                    dims = parse_image_dims(ext, hdr)
                                    if dims:
                                        sampled += 1
                                        max_w = max(max_w, dims[0])
                                        max_h = max(max_h, dims[1])
                                        if dims[0] > 1024 or dims[1] > 768:
                                            over_1024 += 1
                                except Exception:
                                    pass
                except Exception:
                    ext_counts["_non_json_media_map"] = 1

            media_summary = {
                "total_files": sum(ext_counts.values()),
                "total_bytes": sum(ext_bytes.values()),
                "by_ext_count": dict(ext_counts.most_common(15)),
                "by_ext_bytes": dict(ext_bytes.most_common(15)),
                "image_dim_sample": {"sampled": sampled, "max_w": max_w, "max_h": max_h, "exceeds_1024x768": over_1024},
            }
            res = analyze_sqlite_snapshot(db_out, media_summary=media_summary)
            res["source_kind"] = "apkg_readonly_temp"
            res["archive_size_bytes"] = apkg_path.stat().st_size
            return res
    finally:
        shutil.rmtree(td, ignore_errors=True)

def inspect_addons(addons_dir: pathlib.Path):
    addons = []
    if addons_dir.exists():
        for d in sorted(addons_dir.iterdir()):
            if d.is_dir():
                meta = d / "meta.json"
                name = d.name
                if meta.exists():
                    try:
                        m = json.loads(meta.read_text(encoding="utf-8"))
                        name = m.get("name", d.name)
                    except Exception:
                        pass
                addons.append({"id": d.name, "name": name})
    return addons

def main():
    ap = argparse.ArgumentParser(description="Strictly read-only, WAL-safe anonymized Anki structural inventory.")
    ap.add_argument("--apkg", type=pathlib.Path)
    ap.add_argument("--collection", type=pathlib.Path)
    ap.add_argument("--media-dir", type=pathlib.Path)
    ap.add_argument("--addons-dir", type=pathlib.Path)
    args = ap.parse_args()

    out = {}
    if args.collection:
        out["collection"] = inspect_collection(args.collection, args.media_dir)
    if args.apkg:
        out["apkg"] = inspect_apkg(args.apkg)
    if args.addons_dir:
        out["addons"] = inspect_addons(args.addons_dir)
    if not out:
        ap.error("Specify at least one of --collection, --apkg, or --addons-dir")
    print(json.dumps(out, indent=2, sort_keys=True))

if __name__ == "__main__":
    main()
