# StudyOS — Independent Zero-Context Verifier Audit Guide

> **Audience:** An independent, zero-context verification & adversarial review agent with access to the public GitHub repository (`https://github.com/oarasaiah/r36-ultra-x-study-os`) and the flashed 64 GB microSD card (`/dev/mmcblk0`).
>
> **Mission:** Verify every engineering claim independently, reproduce tests and builds, inspect the flashed microSD card **strictly read-only**, and ruthlessly challenge any unverified assumptions, subtle boot blockers, missing runtime packages, or unwired UI placeholders.

---

## 1. Strict Safety Rules (Read First!)

1. **READ-ONLY SD CARD INSPECTION ONLY:**
   - **64 GB Development Card (`/dev/mmcblk0`):** Genuine SanDisk `SL64G`, `serial=0x2bb3cf9d`, `124,735,488` sectors (`59.48 GiB`). Mount **only** with `-o ro` (FAT32) or `-o ro,noload` (ext4), or inspect via `debugfs`, `fsck.vfat -n`, `e2fsck -fn`, `parted -m`, and read-only `dd`. **Never write to `/dev/mmcblk0`.**
   - **Original Stock Card (if attached, e.g. `/dev/sda`):** `87.9 GiB`, `serial=0x0000314f`, labels `EMUELEC`/`STORAGE`/`EEROMS`. **NEVER write to or modify this card** — it is the owner's factory rollback medium.
   - **NEVER touch internal eMMC** on the handheld (`/dev/mmcblk0` on RK3326).
2. **NO PERSONAL DATA OR HOST MODS:**
   - Never access personal desktop Anki profiles, credentials, or AnkiWeb tokens.
   - Never install packages on or alter the NAS host (`ssh nas`); run all builds/tests inside the reproducible Docker containers (`infra/dev/run_dev.sh`, `infra/dev/run_bookworm_arm64.sh`).

---

## 2. Repository Map & Honest Verification Status Matrix

- **Repository:** `https://github.com/oarasaiah/r36-ultra-x-study-os` (active early development, NOT an end-user release).
- **Upstream Anki Backend (not vendored):** Official Anki `26.11` `rslib` pinned at commit `3bd44804` (`../upstream/anki`).
- **Key Recent Milestones on `main`:**
  - `5836725`: Core hardening (`ClockGuard` wall-hint fix, `SystemTelemetrySnapshot`, `LinuxPlatform`, ping-pong A/B `FsOtaInstaller`, atomic `DerivativeCache`, `check_arm64_abi.sh`).
  - `b02c359`: README revamp & dead/stub code excision.
  - `665776d`: Real `html5ever 0.40` + `cssparser 0.38` + `roxmltree 0.21` + `resvg 0.44` + `rquickjs 0.9` renderer + `BoundedByteCache` media caching.
  - `c4dc2dc`: Linux `/dev/fb0` presenter, `evdev` `poll(2)` multiplexer, `SysfsPowerControl`, shared foreground/background `AudioEngine`, `--handheld` entrypoint.
  - `951a2e2`: Debian 12 ARM64 QEMU System VM validation (`1024 MiB` & `768 MiB`, `9/9` E2E, `13.90 MiB` PSS) & physical R36 Ultra X DTB characterization.
  - `0a79760`: Native Rust port of the StudyOS Light (*Warm Paper*) / Dark (*Low-Glare Charcoal*) design system, 42 embedded SVG icons, unmodified Atkinson Hyperlegible Next v2.001 + DejaVu fallback, real Anki FSRS interval labels, deck tree, student stats, and overlays.
  - `91e16db` & `cb0e869`: Rootless Phase C 3-partition MBR microSD builder (`firmware/recipes/build_sbc_image.sh`), independent verifier (`scripts/verify_sbc_image.sh`), `root:root` (`0:0`) P2 ownership fix, and first-boot hardware probe.

### Honest Status Matrix

| Area | Verified (Tests / E2E / VM) | Unverified on Physical Hardware | Known Open Gaps |
|---|---|---|---|
| Official Anki `26.11` `rslib` FSRS, undo, flags, suspend/bury, WAL durability | Unit + `8/8` E2E + 10k soak + Debian 12 ARM64 VM (`13.9 MiB` PSS) | Physical RK3326 SD endurance & cold-boot | On-device AnkiWeb sync UI & full Anki `26.08.1` media-sync conflict suite |
| Native StudyOS UI (`crates/ui`, `crates/launcher`) | `38/38` unit tests + `8/8` E2E (`17.3 MiB` PSS) + live `--web-preview` | Real 4.5" `sitronix,st7703` `/dev/fb0` rendering & readability | `taffy` Flexbox/Grid CSS layout; complex AnKing V12 JS templates; MathJax |
| Handheld Backends (`fbdev`, `evdev`, `SysfsPowerControl`, `AudioEngine`) | Unit tests (struct sizes, `poll(2)`, sysfs mocks, audio pause/resume) | Live `/dev/fb0`, `micro,gamepad` keycodes, `rk915` Wi-Fi, `rk817` PMIC `mW`, ALSA | `--handheld` evdev mapping for new StudyOS overlays (see Challenge #4) |
| Bootable microSD Image (`build_sbc_image.sh`, `verify_sbc_image.sh`) | `VERIFY_SBC_IMAGE: ALL PASS` (MBR, bootloader SHA-256, `fsck`, `uid=0`, ARM64 ELF SHA-256) | **First physical boot on R36 Ultra X** | Stock `KERNEL` initramfs vs. `root=LABEL=` (Challenge #1), `chown -R 0:0` UID flattening (Challenge #2), missing `nocloud` runtime pkgs (Challenge #3) |

---

## 3. Reproducible Verification Tracks

### Track 1 — Governance, Immutable Handoff, Public Hygiene & Licensing
```bash
./scripts/verify_handoff.sh          # Must print 10/10 OK (original handoff/ untouched)
./scripts/check_public_hygiene.sh    # Must print PASS (zero secrets/keys/tokens)
python3 scripts/validate_ledger.py   # Must print ALL OK (R01-R27 + ADRs)
```
**Also check:**
- Confirm no proprietary firmware blobs (`boot16m.bin`, `KERNEL`, `SYSTEM`, `rk915_fw.bin`, `.dtb`, `.img`), personal decks, or preview PNGs were committed in recent commits (`git log --stat -n 10`).
- Audit `LICENSE` (`AGPL-3.0-or-later`) and `THIRD_PARTY_NOTICES.md` (including unmodified Atkinson Hyperlegible Next v2.001 TTFs under Braille Institute's non-derivative free-use license).

### Track 2 — Native Rust Codebase, Unit Tests & E2E Corpus
```bash
./infra/dev/run_dev.sh cargo test --workspace --offline
./infra/dev/run_dev.sh cargo check --features desktop-preview --offline
./infra/dev/run_dev.sh cargo build --release --offline -p ultrax-launcher
./infra/dev/run_dev.sh /workspace/artifacts/cache/ws_target/release/ultrax-launcher --run-e2e-corpus /tmp/audit_e2e
```
**Key source files to audit for stubs, panics, unsafe blocks, or mismatched claims:**
- `crates/anki_adapter/src/lib.rs` (FSRS `describe_next_states`, `deck_tree_rows`, `student_stats`, `grade_presented_card`)
- `crates/render/src/lib.rs` (`html5ever`, `cssparser`, `resvg`, `rquickjs` sandbox limits)
- `crates/media/src/lib.rs` & `crates/media/src/audio.rs` (bounded decode, `DerivativeCache`, `AudioEngine`)
- `crates/ui/src/{lib,theme,icons,fbdev}.rs` (SDF rounded rects, `IconCache`, Atkinson + DejaVu fallback, `/dev/fb0`)
- `crates/input/src/{lib,evdev}.rs` (`poll(2)` loop, debounce, pre-reveal grading lock)
- `crates/platform/src/{lib,power}.rs` (`LinuxPlatform`, `SysfsPowerControl`, `NetworkController`)
- `crates/clock_guard/src/lib.rs` & `crates/ota/src/lib.rs` (RTC-less clock safety, Ed25519 ping-pong A/B OTA)
- `crates/launcher/src/{main,app,web_preview}.rs` (`--handheld`, `StudyApp`, overlays, `--web-preview`)

### Track 3 — ARM64 Cross-Compilation & ABI Verification
```bash
./infra/dev/run_bookworm_arm64.sh cargo build --release --offline --target aarch64-unknown-linux-gnu -p ultrax-launcher
./infra/dev/run_dev.sh bash scripts/check_arm64_abi.sh
```
Verify: `Machine: AArch64`, `Interp: /lib/ld-linux-aarch64.so.1`, `NEEDED` only `[libgcc_s.so.1, libm.so.6, libc.so.6]`, max `GLIBC_2.35`, zero X11/Wayland/GTK/Qt dependencies.

### Track 4 — Direct Read-Only Inspection of Flashed 64 GB MicroSD Card (`/dev/mmcblk0`)
Run these **strictly read-only** commands on the laptop with `/dev/mmcblk0` inserted:
```bash
# 1. Confirm exact target card identity (NOT stock card 0x0000314f!)
echo "serial=$(cat /sys/block/mmcblk0/device/serial) name=$(cat /sys/block/mmcblk0/device/name) sectors=$(cat /sys/block/mmcblk0/size)"
lsblk -o NAME,SIZE,FSTYPE,LABEL,MOUNTPOINT /dev/mmcblk0
sudo parted -m /dev/mmcblk0 unit MiB print

# 2. Verify Rockchip SPL/TPL/U-Boot (sectors 64..32767) SHA-256
# Expected: ade8cb240d70afcd5bd2e64c4c5d49e43b09f5a0d041fb60014e6efc973e5eeb
sudo dd if=/dev/mmcblk0 bs=512 skip=64 count=32704 status=none | sha256sum

# 3. Read-only filesystem integrity checks across all 3 partitions
sudo fsck.vfat -n /dev/mmcblk0p1
sudo e2fsck -fn /dev/mmcblk0p2
sudo e2fsck -fn /dev/mmcblk0p3

# 4. Read-only mount inspection (always unmount immediately after!)
mkdir -p /tmp/audit_p1 /tmp/audit_p2 /tmp/audit_p3
sudo mount -o ro /dev/mmcblk0p1 /tmp/audit_p1
sudo mount -o ro,noload /dev/mmcblk0p2 /tmp/audit_p2
sudo mount -o ro,noload /dev/mmcblk0p3 /tmp/audit_p3

ls -la /tmp/audit_p1 /tmp/audit_p1/extlinux
cat /tmp/audit_p1/boot.ini
cat /tmp/audit_p1/extlinux/extlinux.conf

ls -la /tmp/audit_p2/sbin/init /tmp/audit_p2/usr/lib/systemd/systemd /tmp/audit_p2/opt/ultrax /tmp/audit_p2/opt/ultrax/slots/slot_a/ultrax-launcher
sha256sum /tmp/audit_p2/opt/ultrax/slots/slot_a/ultrax-launcher
# Expected ARM64 binary SHA-256: dde7b540ec07734e8b6dd4e7b8e03f1b903ebd88bc29e67cc812606804f42c69
ls -la /tmp/audit_p2/lib/firmware/rk915* /tmp/audit_p2/lib/modules/5.10.160/kernel/drivers/net/wireless/rockchip_wlan/rk915/rk915.ko
cat /tmp/audit_p2/etc/fstab
ls -la /tmp/audit_p2/etc/systemd/system/multi-user.target.wants /tmp/audit_p2/etc/systemd/system/local-fs.target.wants
ls -la /tmp/audit_p3

sudo umount /tmp/audit_p1 /tmp/audit_p2 /tmp/audit_p3
rmdir /tmp/audit_p1 /tmp/audit_p2 /tmp/audit_p3
```

---

## 4. High-Value Adversarial Challenges (Please Scrutinize & Challenge Ruthlessly!)

Do **not** rubber-stamp this project. Specifically challenge and report on these concrete risk areas:

1. **[HIGH RISK — BOOT BLOCKER CHECK] Stock `KERNEL` Initramfs vs. `root=LABEL=ULTRAX_ROOT`:**
   - P1 currently uses the stock EmuELEC `KERNEL` (`5.10.160`) with `APPEND root=LABEL=ULTRAX_ROOT rootwait rw ...` and NO separate `initrd`.
   - **Challenge:** Inspect `/tmp/audit_p1/KERNEL` (e.g., check if it has an embedded EmuELEC initramfs expecting `boot=UUID=... disk=UUID=...` instead of Debian `root=`, AND note that a Linux kernel without an initramfs cannot resolve `root=LABEL=...` — only `root=/dev/mmcblk1p2` or `root=PARTUUID=...`). Determine whether P1+P2 as currently flashed will actually hand off to Debian `/sbin/init` on the RK3326 or stall in EmuELEC's initramfs!
2. **[HIGH RISK — ROOTFS PERMISSIONS] `chown -R 0:0` on Debian P2 Rootfs:**
   - `build_sbc_image.sh` ran `chown -R 0:0 "$WORK/rootfs_stage"` after `debugfs rdump`.
   - **Challenge:** Check whether that flattened Debian non-root service accounts (`systemd-network`, `messagebus`, `_apt`, etc.) or stripped sticky/setuid bits (`/tmp` `1777`, `su`/`mount`) in a way that breaks `systemd` services on boot.
3. **[MEDIUM RISK — MISSING RUNTIME PACKAGES] Minimal Debian `nocloud` Userspace:**
   - Check `/tmp/audit_p2/usr/bin` for `djpeg` (`libjpeg-turbo-progs`), `aplay` (`alsa-utils`), `wpa_supplicant`, `iw`, and `tailscale`. Pure-Rust image decoding works without `djpeg`, but scaled-IDCT subprocess JPEG, ALSA CLI playback, and Wi-Fi bring-up require those ARM64 packages baked into P2.
4. **[MEDIUM RISK — HANDHELD INPUT WIRING] `--handheld` Action Mapping:**
   - Audit `crates/launcher/src/main.rs` (`run_handheld`) against `crates/launcher/src/app.rs` (`AppAction`). Verify whether `ToggleActions`, `ToggleSwitcher`, `ToggleQuickControls`, `Back`, `NavLeft`, `NavRight`, and `ToggleTheme` are wired in `--handheld` mode (not just `--web-preview`).
5. **[MEDIUM RISK — UNWIRED UI HOOKS] Live Hardware vs. Placeholder State in `StudyApp`:**
   - Audit `crates/launcher/src/app.rs` to distinguish real Anki `rslib` / `SystemTelemetrySnapshot` data from UI-only state (`Background audio · Idle`, `Local ready` sync label, `A/B slot healthy` updates label, and `QuickControls` brightness/volume/Wi-Fi sliders calling `SysfsPowerControl`).
6. **[MEDIUM RISK — RENDERER FIDELITY]:**
   - Audit `crates/render/src/lib.rs` & `crates/ui/src/lib.rs` against real AnKing V12 card complexity (`taffy` Flexbox/Grid not yet wired, complex JS DOM/Canvas APIs, MathJax).
7. **[LOW/MEDIUM RISK — OFFLINE COLD BOOT CLOCK]:**
   - Audit `crates/clock_guard/src/lib.rs` + `StudyApp::open` when an RTC-less RK3326 boots with `1970-01-01` epoch time before Wi-Fi/NTP sync.

---

## 5. Suggested Verifier Report Format

Please structure your independent audit report as:
- **Track Verdicts (`PASS` / `WARN` / `FAIL` / `BLOCKER`)** for Tracks 1–4.
- **Confirmed Boot Blockers** (must fix before expecting a clean physical boot).
- **Code / Architecture Findings** with exact `file:line` references and reproduction commands.
- **Discrepancies** between `README.md` / docs / ledger claims and actual code or SD card contents.
