#!/usr/bin/env python3
"""Provisional stdlib-only Flattened Device Tree (.dtb) header & node scanner.
Does not replace full `dtc -I dtb -O dts` decompilation."""
import hashlib, pathlib, struct, sys

FDT_MAGIC = 0xD00DFEED
FDT_BEGIN_NODE = 1
FDT_END_NODE = 2
FDT_PROP = 3
FDT_NOP = 4
FDT_END = 9

def align4(n):
    return (n + 3) & ~3

def inspect_dtb(path: pathlib.Path):
    data = path.read_bytes()
    sha = hashlib.sha256(data).hexdigest()
    magic, totalsize, off_struct, off_strings, off_rsv, version, last_comp = struct.unpack_from(">7I", data, 0)
    if magic != FDT_MAGIC:
        raise ValueError(f"Invalid FDT magic: {hex(magic)}")

    pos = off_struct
    depth = 0
    stack = []
    root_model = None
    root_compat = None
    top_nodes = []
    interesting = []
    keywords = ("panel", "dsi", "joypad", "gpio-keys", "adc-keys", "sound", "codec", "wifi", "sdio", "wireless", "reserved-memory", "battery", "charger", "backlight", "thermal", "pmic", "rtc")

    while pos < len(data):
        (token,) = struct.unpack_from(">I", data, pos)
        pos += 4
        if token == FDT_BEGIN_NODE:
            end = data.index(b"\x00", pos)
            name = data[pos:end].decode("ascii", errors="replace")
            pos = align4(end + 1)
            stack.append(name)
            depth += 1
            if depth == 2:
                top_nodes.append(name)
            low = name.lower()
            if any(k in low for k in keywords):
                interesting.append("/" + "/".join(p for p in stack if p))
        elif token == FDT_END_NODE:
            stack.pop()
            depth -= 1
        elif token == FDT_PROP:
            plen, nameoff = struct.unpack_from(">2I", data, pos)
            pos += 8
            pval = data[pos:pos + plen]
            pos = align4(pos + plen)
            send = data.index(b"\x00", off_strings + nameoff)
            pname = data[off_strings + nameoff:send].decode("ascii", errors="replace")
            if depth == 1 and pname == "model":
                root_model = pval.rstrip(b"\x00").decode("utf-8", errors="replace")
            elif depth == 1 and pname == "compatible":
                root_compat = [x.decode("utf-8", errors="replace") for x in pval.split(b"\x00") if x]
        elif token == FDT_NOP:
            continue
        elif token == FDT_END:
            break
        else:
            break

    print(f"FILE: {path.name}")
    print(f"  size={len(data)} totalsize={totalsize} version={version} compat_ver={last_comp}")
    print(f"  sha256={sha}")
    print(f"  model={root_model}")
    print(f"  compatible={root_compat}")
    print(f"  top_nodes_count={len(top_nodes)}")
    print(f"  interesting_nodes ({len(interesting)}):")
    for n in sorted(set(interesting))[:40]:
        print(f"    {n}")

if __name__ == "__main__":
    for arg in sys.argv[1:]:
        inspect_dtb(pathlib.Path(arg))
