#!/usr/bin/env python3
"""Deterministic newc cpio + gzip initrd builder for UltraX Study OS (zero external cpio dependency)."""
import gzip, io, os, sys
from pathlib import Path

def cpio_entry(name: str, mode: int, data: bytes, ino: int) -> bytes:
    name_b = name.encode("utf-8") + b"\x00"
    nlink = 2 if (mode & 0o170000) == 0o040000 else 1
    hdr = (
        f"070701{ino:08x}{mode:08x}{0:08x}{0:08x}{nlink:08x}{0:08x}"
        f"{len(data):08x}{0:08x}{0:08x}{0:08x}{0:08x}{len(name_b):08x}{0:08x}"
    ).encode("ascii")
    out = bytearray(hdr)
    out.extend(name_b)
    while len(out) % 4 != 0:
        out.append(0)
    out.extend(data)
    while len(out) % 4 != 0:
        out.append(0)
    return bytes(out)

def main():
    if len(sys.argv) != 4:
        print(f"Usage: {sys.argv[0]} <busybox-static-arm64> <ultrax-init> <out.gz>", file=sys.stderr)
        sys.exit(1)
    bb_path, init_path, out_path = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])
    bb_bytes = bb_path.read_bytes()
    init_bytes = init_path.read_bytes()

    buf = io.BytesIO()
    ino = 1
    for d in ["bin", "dev", "proc", "sys", "newroot", "mnt", "mnt/boot"]:
        buf.write(cpio_entry(d, 0o040755, b"", ino)); ino += 1
    buf.write(cpio_entry("bin/busybox", 0o100755, bb_bytes, ino)); ino += 1
    buf.write(cpio_entry("bin/sh", 0o120777, b"busybox", ino)); ino += 1
    buf.write(cpio_entry("ultrax-init", 0o100755, init_bytes, ino)); ino += 1
    buf.write(cpio_entry("TRAILER!!!", 0, b"", 0))

    raw = buf.getvalue()
    with gzip.GzipFile(filename="", mode="wb", fileobj=open(out_path, "wb"), mtime=0) as gz:
        gz.write(raw)
    print(f"Built {out_path} ({out_path.stat().st_size} bytes gz, {len(raw)} bytes cpio)")

if __name__ == "__main__":
    main()
