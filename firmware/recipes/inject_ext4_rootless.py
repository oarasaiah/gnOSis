#!/usr/bin/env python3
"""
100% rootless, metadata-preserving ext4 overlay injector using debugfs -w.
Preserves all existing Debian inodes (UID/GID, setuid/setgid/sticky bits, symlinks).
Normalizes merged-/usr top-level /bin, /sbin, /lib paths to /usr/* before injection
so Debian merged-/usr symlinks are never collided with.
"""
import os, stat, subprocess, sys
from pathlib import Path

MERGED_PREFIXES = ("/bin/", "/sbin/", "/lib/")

def normalize_path(rel: str) -> str:
    p = "/" + rel.lstrip("/")
    for pref in MERGED_PREFIXES:
        if p.startswith(pref):
            return "/usr" + p
    if p in ("/bin", "/sbin", "/lib"):
        return "/usr" + p
    return p

def main():
    if len(sys.argv) != 3:
        print(f"Usage: {sys.argv[0]} <ext4.img> <overlay_dir>", file=sys.stderr)
        sys.exit(1)
    img = Path(sys.argv[1])
    overlay = Path(sys.argv[2]).resolve()

    dirs = set()
    files = []
    links = []

    for root, dirnames, filenames in os.walk(overlay, followlinks=False):
        rpath = Path(root)
        rel_root = rpath.relative_to(overlay).as_posix()
        if rel_root != ".":
            np = normalize_path(rel_root)
            dirs.add(np)
        for d in list(dirnames):
            dp = rpath / d
            if dp.is_symlink():
                target = os.readlink(dp)
                np = normalize_path(dp.relative_to(overlay).as_posix())
                links.append((np, target))
                dirnames.remove(d)
        for f in filenames:
            fp = rpath / f
            np = normalize_path(fp.relative_to(overlay).as_posix())
            parent = os.path.dirname(np)
            if parent and parent != "/":
                parts = parent.strip("/").split("/")
                for i in range(1, len(parts) + 1):
                    dirs.add("/" + "/".join(parts[:i]))
            if fp.is_symlink():
                links.append((np, os.readlink(fp)))
            else:
                mode = stat.S_IMODE(fp.lstat().st_mode)
                files.append((np, str(fp), mode))

    # Build debugfs -w command batch
    cmds = []
    for d in sorted(dirs, key=lambda x: (x.count("/"), x)):
        cmds.append(f"mkdir {d}")

    for np, local_path, mode in sorted(files):
        cmds.append(f"rm {np}")
        cmds.append(f"write {local_path} {np}")
        full_mode = 0o100000 | mode
        cmds.append(f"set_inode_field {np} uid 0")
        cmds.append(f"set_inode_field {np} gid 0")
        cmds.append(f"set_inode_field {np} mode 0{full_mode:o}")

    for np, target in sorted(links):
        cmds.append(f"rm {np}")
        cmds.append(f"symlink {np} {target}")
        cmds.append(f"set_inode_field {np} uid 0")
        cmds.append(f"set_inode_field {np} gid 0")

    script_text = "\n".join(cmds) + "\n"
    proc = subprocess.run(
        ["debugfs", "-w", str(img)],
        input=script_text,
        text=True,
        capture_output=True,
    )
    # Ignore benign "File exists" on mkdir and "File not found" on pre-rm; fail on any real write/symlink error
    bad_lines = []
    for line in (proc.stderr or "").splitlines():
        if any(ok in line for ok in (
            "debugfs ",
            "Ext2 file already exists", "Ext2 directory already exists",
            "File not found by ext2_lookup",
        )):
            continue
        if line.strip():
            bad_lines.append(line)
    if proc.returncode != 0 or bad_lines:
        print("ERROR: debugfs -w injection failed:", file=sys.stderr)
        for l in bad_lines[:40]:
            print("  ", l, file=sys.stderr)
        sys.exit(1)
    print(f"Injected {len(files)} files, {len(links)} symlinks, {len(dirs)} dirs into {img.name} (metadata preserved)")

if __name__ == "__main__":
    main()
