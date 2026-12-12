#!/usr/bin/env python3
"""Strictly read-only Anki collection / .apkg structural inventory tool.
Outputs ONLY anonymized structural telemetry (zero card text, zero personal data).
"""
import argparse, collections, json, pathlib, re, shutil, sqlite3, sys, tempfile, zipfile

HTML_TAG_RE = re.compile(r"<([a-zA-Z][a-zA-Z0-9-]*)\b")
SOUND_RE = re.compile(r"\[sound:([^\]]+)\]")
IMG_SRC_RE = re.compile(r"<img[^>]+src=[\"']([^\"']+)[\"']", re.IGNORECASE)

def analyze_sqlite(db_path: pathlib.Path, media_map=None, media_sizes=None):
    uri = f"file:{db_path.as_posix()}?mode=ro&immutable=1"
    conn = sqlite3.connect(uri, uri=True)
    cur = conn.cursor()

    tables = {r[0] for r in cur.execute("SELECT name FROM sqlite_master WHERE type='table'")}
    col_row = cur.execute("SELECT ver, models, decks, conf FROM col LIMIT 1").fetchone()
    schema_ver = col_row[0] if col_row else None

    note_count = cur.execute("SELECT COUNT(*) FROM notes").fetchone()[0] if "notes" in tables else 0
    card_count = cur.execute("SELECT COUNT(*) FROM cards").fetchone()[0] if "cards" in tables else 0
    revlog_count = cur.execute("SELECT COUNT(*) FROM revlog").fetchone()[0] if "revlog" in tables else 0

    models_json = json.loads(col_row[1]) if (col_row and col_row[1]) else {}
    decks_json = json.loads(col_row[2]) if (col_row and col_row[2]) else {}

    # Also support newer Anki schema with notetypes/templates tables
    template_features = collections.Counter()
    html_tags = collections.Counter()
    notetype_count = len(models_json)
    if "notetypes" in tables and notetype_count == 0:
        notetype_count = cur.execute("SELECT COUNT(*) FROM notetypes").fetchone()[0]

    for m in models_json.values():
        css = m.get("css", "") or ""
        if "@font-face" in css:
            template_features["css_font_face"] += 1
        if "display: flex" in css or "display:flex" in css:
            template_features["css_flexbox"] += 1
        if "display: grid" in css or "display:grid" in css:
            template_features["css_grid"] += 1
        if "@media" in css:
            template_features["css_media_query"] += 1
        if m.get("type") == 1:
            template_features["model_type_cloze"] += 1
        for tmpl in m.get("tmpls", []):
            combined = (tmpl.get("qfmt", "") or "") + "\n" + (tmpl.get("afmt", "") or "")
            for tag in HTML_TAG_RE.findall(combined):
                html_tags[tag.lower()] += 1
            if "<script" in combined.lower():
                template_features["template_javascript"] += 1
            if "{{cloze:" in combined:
                template_features["template_cloze"] += 1
            if "{{type:" in combined:
                template_features["template_type_answer"] += 1
            if "{{#" in combined or "{{^" in combined:
                template_features["template_conditional"] += 1
            if "image-occlusion" in combined.lower() or "io-" in combined.lower():
                template_features["template_image_occlusion"] += 1

    # Scan note fields strictly for structural feature markers (never store/print text)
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
            if "<table" in flds.lower():
                field_features["notes_with_html_table"] += 1
            if "<svg" in flds.lower():
                field_features["notes_with_inline_svg"] += 1
            if "<script" in flds.lower():
                field_features["notes_with_inline_script"] += 1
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

    media_summary = {}
    if media_sizes is not None:
        ext_counts = collections.Counter()
        ext_bytes = collections.Counter()
        for name, sz in media_sizes.items():
            ext = pathlib.Path(name).suffix.lower() or "(none)"
            ext_counts[ext] += 1
            ext_bytes[ext] += sz
        media_summary = {
            "total_files": len(media_sizes),
            "total_bytes": sum(media_sizes.values()),
            "by_ext_count": dict(ext_counts.most_common()),
            "by_ext_bytes": dict(ext_bytes.most_common()),
        }

    return {
        "schema_version": schema_ver,
        "counts": {
            "notes": note_count,
            "cards": card_count,
            "revlog": revlog_count,
            "notetypes": notetype_count,
            "decks": len(decks_json),
        },
        "template_features": dict(template_features),
        "field_features": dict(field_features),
        "top_template_html_tags": dict(html_tags.most_common(20)),
        "sound_ref_extensions": dict(sound_exts.most_common()),
        "image_ref_extensions": dict(img_exts.most_common()),
        "media_summary": media_summary,
    }

def inspect_apkg(apkg_path: pathlib.Path):
    with tempfile.TemporaryDirectory(prefix="anki_inv_ro_") as td:
        tdp = pathlib.Path(td)
        with zipfile.ZipFile(apkg_path, "r") as zf:
            names = zf.namelist()
            db_name = next((n for n in ("collection.anki21", "collection.anki2") if n in names), None)
            if not db_name:
                raise RuntimeError(f"No supported SQLite DB in {apkg_path.name} (found: {names[:10]})")
            db_out = tdp / db_name
            with zf.open(db_name) as src, open(db_out, "wb") as dst:
                shutil.copyfileobj(src, dst)
            media_sizes = {}
            if "media" in names:
                raw_media = zf.read("media")
                try:
                    mmap = json.loads(raw_media.decode("utf-8"))
                    for k, fname in mmap.items():
                        if k in names:
                            media_sizes[fname] = zf.getinfo(k).file_size
                except Exception:
                    media_sizes = {"_protobuf_or_compressed_media_map": len(raw_media)}
            res = analyze_sqlite(db_out, media_sizes=media_sizes)
            res["source_kind"] = "apkg_readonly_temp"
            res["archive_size_bytes"] = apkg_path.stat().st_size
            return res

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
    ap = argparse.ArgumentParser(description="Strictly read-only anonymized Anki structural inventory.")
    ap.add_argument("--apkg", type=pathlib.Path, help="Path to .apkg/.colpkg archive")
    ap.add_argument("--collection", type=pathlib.Path, help="Path to collection.anki2 SQLite DB")
    ap.add_argument("--addons-dir", type=pathlib.Path, help="Path to Anki addons21 directory")
    args = ap.parse_args()

    out = {}
    if args.apkg:
        out["apkg"] = inspect_apkg(args.apkg)
    if args.collection:
        out["collection"] = analyze_sqlite(args.collection)
    if args.addons_dir:
        out["addons"] = inspect_addons(args.addons_dir)
    if not out:
        ap.error("Specify at least one of --apkg, --collection, or --addons-dir")
    print(json.dumps(out, indent=2, sort_keys=True))

if __name__ == "__main__":
    main()
