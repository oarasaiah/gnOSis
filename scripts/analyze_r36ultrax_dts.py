#!/usr/bin/env python3
"""Extract key hardware nodes from decompiled R36UltraX 4.4 and 5.10 .dts files."""
import pathlib, re, sys

def extract_block(text, header_re):
    m = re.search(header_re, text, re.MULTILINE)
    if not m:
        return "(not found)"
    start = m.start()
    depth = 0
    i = text.index("{", start)
    for j in range(i, len(text)):
        if text[j] == "{":
            depth += 1
        elif text[j] == "}":
            depth -= 1
            if depth == 0:
                return text[start:j+2]
    return text[start:start+2000]

for label, fn in [("4.4", "/workspace/artifacts/raw_logs/dts/r36ultrax-4.4.dts"), ("5.10", "/workspace/artifacts/raw_logs/dts/r36ultrax-5.10.dts")]:
    txt = pathlib.Path(fn).read_text(encoding="utf-8")
    print("=" * 70)
    print(f"DTS {label} ({len(txt.splitlines())} lines)")
    print("=" * 70)
    print("--- JOYPAD ---")
    print(extract_block(txt, r"^\s*odroidgo3-joypad\s*\{")[:2400])
    print("--- PANEL ---")
    print(extract_block(txt, r"^\s*panel@0\s*\{")[:1500])
    print("--- RESERVED-MEMORY ---")
    print(extract_block(txt, r"^\s*reserved-memory\s*\{")[:1000])
    print("--- PMIC BATTERY/CHARGER/RTC ---")
    pmic = extract_block(txt, r"^\s*pmic@20\s*\{")
    for sub in ("battery", "charger", "rtc"):
        b = extract_block(pmic, rf"^\s*{sub}\s*\{{")
        print(f"  [{sub}]:", " ".join(b[:450].split()))
    print("--- WIRELESS-WLAN ---")
    print(extract_block(txt, r"^\s*wireless-wlan\s*\{")[:600])
