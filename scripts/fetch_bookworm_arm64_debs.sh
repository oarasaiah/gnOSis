#!/usr/bin/env bash
# Deterministically downloads official Debian 12 (bookworm) arm64 .deb packages and their
# missing runtime dependencies into /workspace/artifacts/cache/bookworm_debs/ (verified via SHA-256).
set -euo pipefail

CACHE_DIR="${1:-/workspace/artifacts/cache/bookworm_debs}"
mkdir -p "$CACHE_DIR"

python3 - "$CACHE_DIR" << "PYEOF"
import hashlib, lzma, os, re, sys, urllib.request
from pathlib import Path

cache_dir = Path(sys.argv[1])
MIRROR = "https://deb.debian.org/debian"
INDEX_URL = f"{MIRROR}/dists/bookworm/main/binary-arm64/Packages.xz"
INDEX_CACHE = cache_dir / "Packages.xz"

if not INDEX_CACHE.exists():
    print(f"Downloading {INDEX_URL} ...")
    urllib.request.urlretrieve(INDEX_URL, INDEX_CACHE)

print("Parsing Debian bookworm arm64 Packages index...")
pkgs = {}
cur = {}
with lzma.open(INDEX_CACHE, "rt", encoding="utf-8", errors="replace") as f:
    for line in f:
        line = line.rstrip("\n")
        if not line:
            if "Package" in cur:
                pkgs[cur["Package"]] = cur
            cur = {}
        elif ": " in line and not line.startswith(" "):
            k, v = line.split(": ", 1)
            cur[k] = v
    if "Package" in cur:
        pkgs[cur["Package"]] = cur

# Packages already installed in debian-12-nocloud-arm64.qcow2 (280 baseline packages)
# We only need to pull runtime shared-lib & tool dependencies not already present.
BASELINE = {
    "adduser","apparmor","apt","base-files","base-passwd","bash","bsdextrautils","bsdutils",
    "ca-certificates","coreutils","cpio","curl","dash","dbus","debconf","debianutils",
    "diffutils","dmsetup","dpkg","e2fsprogs","ethtool","file","findutils","gcc-12-base",
    "gettext-base","gpgv","grep","gzip","hostname","init","init-system-helpers","iproute2",
    "iptables","iputils-ping","kmod","less","libacl1","libapparmor1","libargon2-1","libattr1",
    "libaudit1","libblkid1","libbpf1","libbrotli1","libbsd0","libbz2-1.0","libc-bin","libc6",
    "libcap-ng0","libcap2","libcom-err2","libcrypt1","libcryptsetup12","libcurl4","libdb5.3",
    "libdbus-1-3","libdebconfclient0","libdevmapper1.02.1","libelf1","libexpat1","libext2fs2",
    "libfdisk1","libffi8","libfreetype6","libfuse2","libgcc-s1","libgcrypt20","libgdbm6",
    "libglib2.0-0","libgmp10","libgnutls30","libgpg-error0","libgssapi-krb5-2","libhogweed6",
    "libicu72","libidn2-0","libip4tc2","libip6tc2","libjemalloc2","libjson-c5","libk5crypto3",
    "libkeyutils1","libkmod2","libkrb5-3","libkrb5support0","libldap-2.5-0","liblmdb0","liblz4-1",
    "liblzma5","libmagic1","libmd0","libmnl0","libmount1","libncursesw6","libnettle8","libnewt0.52",
    "libnfnetlink0","libnftnl11","libnghttp2-14","libnsl2","libp11-kit0","libpam0g","libpcap0.8",
    "libpci3","libpcre2-8-0","libpipeline1","libpng16-16","libpopt0","libpsl5","libreadline8",
    "libsasl2-2","libseccomp2","libselinux1","libsepol2","libslang2","libsmartcols1","libsodium23",
    "libsqlite3-0","libss2","libssh2-1","libssl3","libstdc++6","libsystemd0","libtasn1-6",
    "libtinfo6","libtirpc3","libudev1","libunistring2","libuuid1","libuv1","libwrap0","libxml2",
    "libxtables12","libxxhash0","libyaml-0-2","libzstd1","login","lsb-release","mawk","mount",
    "nano","ncurses-base","ncurses-bin","netbase","openssl","passwd","perl-base","psmisc",
    "python3","sed","sensible-utils","socat","sudo","systemd","systemd-sysv","sysvinit-utils",
    "tar","tzdata","ucf","udev","usr-is-merged","util-linux","xz-utils","zlib1g","zstd",
    "lsb-base","init-system-helpers","sensible-utils","debconf-2.0","awk","sh"
}

ROOT_WANT = [
    "busybox-static",
    "libjpeg-turbo-progs",
    "alsa-utils",
    "wpasupplicant",
    "iw",
    "dosfstools",
    "dropbear-bin",
    "fonts-dejavu-core",
    "poppler-utils",
]

resolved = []
seen = set()

def resolve(name):
    if name in seen or name in BASELINE:
        return
    if name not in pkgs:
        return
    seen.add(name)
    meta = pkgs[name]
    deps_raw = meta.get("Pre-Depends", "") + ", " + meta.get("Depends", "")
    for group in deps_raw.split(","):
        group = group.strip()
        if not group:
            continue
        # Pick first alternative that is in BASELINE or pkgs
        alts = [re.sub(r"[:( ].*", "", a.strip()) for a in group.split("|")]
        if any(a in BASELINE for a in alts):
            continue
        for a in alts:
            if a in pkgs:
                resolve(a)
                break
    resolved.append(name)

for w in ROOT_WANT:
    resolve(w)

print(f"Resolved {len(resolved)} Debian bookworm arm64 packages: {resolved}")
manifest = []
for name in resolved:
    meta = pkgs[name]
    fn = meta["Filename"]
    expected_sha = meta["SHA256"]
    out = cache_dir / os.path.basename(fn)
    if out.exists():
        got = hashlib.sha256(out.read_bytes()).hexdigest()
        if got != expected_sha:
            out.unlink()
    if not out.exists():
        url = f"{MIRROR}/{fn}"
        print(f"  GET {os.path.basename(fn)}")
        urllib.request.urlretrieve(url, out)
    got = hashlib.sha256(out.read_bytes()).hexdigest()
    assert got == expected_sha, f"SHA-256 mismatch for {out}: {got} != {expected_sha}"
    manifest.append(f"{expected_sha}  {out.name}  {name}={meta["Version"]}")

(cache_dir / "SHA256SUMS.txt").write_text("\n".join(manifest) + "\n")
print(f"FETCH_BOOKWORM_ARM64_DEBS: PASS ({len(manifest)} verified .deb files in {cache_dir})")
PYEOF
