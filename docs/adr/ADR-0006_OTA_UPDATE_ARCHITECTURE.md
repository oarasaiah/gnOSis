# ADR-0006: Private NAS OTA Update & Atomic Rollback Architecture (`R22`, `R21`)
- **Decision**: Separate `Application`, `OsRootfs`, and `KernelFirmware` artifact classes; sign manifests with Ed25519 (`ring 0.17.14`, zero new crypto deps) using a rotatable `TrustedKeyring`; enforce SHA-256 payload verification, `2× + 64 MiB` free-space margin, `anti_rollback_epoch` (allowing explicit user-authorized rollback), and `PendingFirstBoot -> ActiveConfirmed / AutomaticRollback` state machine.
- **Data Separation**: `/data/study` (Anki collection, revlog, media, backups) lives strictly outside replaceable app/OS slots so rollbacks NEVER restore stale study data or lose reviews.
- **Distribution**: Pull-only over private Tailscale/NAS HTTPS (no public NAS exposure). Final physical partition layout (A/B vs transactional rootfs + atomic app slots) deferred until stock 128 GB SD card and U-Boot `boot.ini` are characterized at Gate G4.

## 2026-12-24 Addendum (Supersedes Private NAS Distribution)
- **Authority**: Owner Alpha Plan (`2026-12-24`, Revision 2, §01, §10, §21 Q1/Q6/Q7).
- **Distribution**: Public, anonymous signed GitHub Releases / prereleases on `oarasaiah/gnOSis` supersede private NAS-only OTA distribution for `R22`/`T18`. Independent on-device Ed25519 signature verification, SHA-256 payload checks, anti-rollback epochs, boot-attempt supervision (`<=2` failed boots), and automatic rollback with candidate quarantine remain mandatory.
- **Standalone Rule**: No NAS, Tailscale tailnet, GitHub token, or phone is required for updates or recovery.
