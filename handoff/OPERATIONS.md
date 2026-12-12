# Orchestration, NAS, Git and release operations
## Owner questions (G0)
Ask in one concise batch, then follow up only where needed: NAS hostname/OS/architecture, authorized SSH account and project directory, CPU/RAM/SSD quotas, VM tooling and whether root/admin changes are permitted; whether NAS has backups and free space for multiple 128 GB images; preferred private Git host/repo name and license intent; Anki desktop version, sync workflow, collection size, card types/add-ons, representative anonymized fixtures and permission for local data access; desired editing/import/export scope; grade mapping and navigation preferences; acceptable renderer limitations; performance target priorities, brightness and battery test method; spare reputable SD card/reader availability; return deadline and conditions; permitted device flashing, network exposure and credential handling. Ask whether proposed test counts and thresholds are acceptable. Never ask for passwords in chat or commit them. Record answers, date, owner and affected requirements. If blocked, continue independent safe work and mark dependencies blocked. Do not assume NAS specs from laptop or previous projects.

## NAS testbench
Use dedicated unprivileged account, project directory and quotas; avoid interfering with storage services, backups or other workloads. Check `uname -m`, `lscpu`, `free -h`, `df -h`, `lsblk`, virtualization support and existing VM/container tooling read-only. Owner approves package installs, firewall, SSH or hypervisor changes. Use isolated VM for untrusted firmware; no host disk passthrough, no privileged containers, no host credentials, default NAT/limited networking. Reserve host headroom and set CPU/memory/I/O limits; log resource allocation and host contention. Keep builds, VM disks, fixtures and results on SSD; thin provisioning with free-space alerts; large images outside Git. Native host unit tests and cross compilation first; ARM64 guest integration second. x86 host uses QEMU TCG, not KVM for ARM; ARM host may use KVM if available. Generic `virt` machine does not emulate RK3326 peripherals. Do not boot board DTB against virt and interpret failures as board incompatibility.

Example VM command (illustrative, adapt paths and guest boot method; not executed):
```sh
qemu-img create -f qcow2 guest.qcow2 128G
qemu-system-aarch64 -machine virt -cpu cortex-a53 -accel tcg -smp 4 -m 1024 \
  -drive if=none,id=disk,file=guest.qcow2,format=qcow2 \
  -device virtio-blk-device,drive=disk -netdev user,id=n0 \
  -device virtio-net-device,netdev=n0 -nographic \
  -kernel /approved/guest/Image -initrd /approved/guest/initrd \
  -append 'console=ttyAMA0 root=/dev/vda2 ro'
```
Root partition, kernel/initrd and boot method must match guest image; alternatively use appropriate AArch64 UEFI firmware. Add virtio GPU/display or offscreen 1024x768 rendering test separately. CPU model approximates ISA, not speed. Use host cgroups/QEMU throttling or guest synthetic I/O tests to model SD latency, calibrate against physical device later. Do not equate VM time, GPU or power with hardware. Test at 1024 MiB and reduced usable RAM (e.g. 768 MiB) as stress scenario. Record kernel/libc versions and match target userspace ABI; inspect `file`, `readelf -h -l -d`, dynamic dependencies, target triple and linker. Cross-build with pinned Rust toolchain and sysroot; avoid assuming glibc version. Test release binary on guest and real board. Use cargo lockfile, locked builds, dependency audit and offline cache after acquisition. No unsupported claims of bit-identical images; measure reproducibility and explain timestamps/UUID differences.

## Repository structure
```
README.md  AGENTS.md  LICENSE (after review)  Cargo.toml  Cargo.lock
handoff/  docs/{requirements,adr,hardware,runbooks,release}/
ledger/{events,experiments,decisions,issues}/
crates/  firmware/{patches,configs,recipes}/  infra/{vm,ci}/
tests/{fixtures,oracle,integration,hardware}/  scripts/  manifests/
```
Private repo initially. Commit handoff baseline, branch per issue/worktree, small atomic commits with requirement/experiment IDs. Never force-push shared history; review via PR or equivalent, independent validator signs off. Preserve failed experiments as ledger entries and branches/tags where useful; do not rewrite history to hide failures. Pin upstream submodules/commits and toolchains; record patches and licenses. Use annotated tags `phase1-gN`, `v0.1.0-rc.N`, final owner-approved tag. Keep artifact hashes, paths and provenance in Git; large images/logs in access-controlled NAS artifact store with backups and retention. No private decks, tokens, MACs, serials, stock ROMs, proprietary blobs without permission, or personal paths in public repo. Secret scan, dependency/license audit, SBOM and source offer review before public release. Public publication requires explicit owner approval; AGPL obligations for derived Anki code must be assessed, not assumed satisfied by MIT wrapper.

## Daily/continuous workflow
Orchestrator tracks issue dependencies, open questions, gate state, active agents, test runs and blockers. Agents append ledger entries for every meaningful change, including negative results, exact commands and artifacts. Before integration run formatting/lint, unit, differential, integration and security tests; report failures without suppressing. CI runs on NAS with timeouts, resource limits and no production credentials. Independent validator reproduces from clean checkout. Owner gets concise checkpoint summaries with links to evidence and questions; no invented completion percentages. Stop on data loss, unsafe hardware behavior, unapproved writes or scope conflict. Resume only after documented corrective action.

## Release package
Deliver source commit/tag, build instructions, pinned dependencies, flashable image with SHA256 and size, exact supported device fingerprint, partition manifest, rollback stock backup instructions (private), test report and raw evidence index, known limitations, performance/power comparisons, user guide, security/license notices, SBOM, update/rollback procedure and field-test plan. No credentials or owner data in image. Keep a known-good previous image and separate user data backup. Release candidate must be installable from clean media by owner following instructions; verify restore before final acceptance.
