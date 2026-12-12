#!/usr/bin/env python3
"""Generates a synthetic .apkg fixture (zero real study data) for testing."""
import json, pathlib, sqlite3, sys, tempfile, zipfile

def generate(out_path: pathlib.Path):
    with tempfile.TemporaryDirectory() as td:
        db_path = pathlib.Path(td) / "collection.anki2"
        conn = sqlite3.connect(db_path)
        cur = conn.cursor()
        cur.executescript("""
            CREATE TABLE col (id integer primary key, crt integer, mod integer, scm integer, ver integer, dty integer, usn integer, ls integer, conf text, models text, decks text, dconf text, tags text);
            CREATE TABLE notes (id integer primary key, guid text, mid integer, mod integer, usn integer, tags text, flds text, sfld integer, csum integer, flags integer, data text);
            CREATE TABLE cards (id integer primary key, nid integer, did integer, ord integer, mod integer, usn integer, type integer, queue integer, due integer, ivl integer, factor integer, reps integer, lapses integer, left integer, odue integer, odid integer, flags integer, data text);
            CREATE TABLE revlog (id integer primary key, cid integer, usn integer, ease integer, ivl integer, lastIvl integer, factor integer, time integer, type integer);
        """)
        models = {
            "1": {
                "id": 1, "name": "SyntheticCloze", "type": 1,
                "css": ".card { display: flex; font-size: 20px; } @media (max-width: 800px) {}",
                "tmpls": [{"name": "Cloze", "qfmt": "<div>{{cloze:Text}}</div>{{#Extra}}<p>{{Extra}}</p>{{/Extra}}<script>console.log(1)</script>", "afmt": "{{cloze:Text}}<hr>{{Extra}}"}]
            }
        }
        decks = {"1": {"id": 1, "name": "SyntheticDeck"}}
        cur.execute("INSERT INTO col VALUES (1,0,0,0,11,0,0,0,'{}',?,?,'{}','{}')", (json.dumps(models), json.dumps(decks)))
        cur.execute("INSERT INTO notes VALUES (1,'g1',1,0,0,'','{{c1::Synthetic}} \\(E=mc^2\\) <img src=\"fig.png\"> [sound:clip.mp3]\x1f<table><tr><td>x</td></tr></table>',0,0,0,'')")
        cur.execute("INSERT INTO cards VALUES (1,1,1,0,0,0,0,0,1,0,0,0,0,0,0,0,0,'')")
        conn.commit()
        conn.close()

        with zipfile.ZipFile(out_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            zf.write(db_path, "collection.anki2")
            zf.writestr("media", json.dumps({"0": "fig.png", "1": "clip.mp3"}))
            zf.writestr("0", b"\x89PNG\r\n\x1a\n" + b"\x00" * 32)
            zf.writestr("1", b"ID3" + b"\x00" * 32)

if __name__ == "__main__":
    out = pathlib.Path(sys.argv[1])
    generate(out)
    print(f"GENERATED={out}")
