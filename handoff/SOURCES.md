# Technical reference index and evidence limits
Checked public search results 2026-12-12. These are entry points and summarized findings, not vendored source trees or firmware. Agents must acquire pinned upstream artifacts and verify exact revisions before building. Links marked reference are useful official documentation locations, not independently inspected in this handoff. No proprietary downloads bundled.

| ID | Source | Finding / use |
|---|---|---|
| S01 | https://github.com/lcdyk0517/arkos4clone | Inspected search result: RK3326 port, boot/rootfs/uboot/scripts, DTB tools, MIT repo metadata; kernel variants. |
| S02 | https://github.com/lcdyk0517/arkos4clone/wiki | Inspected: UDT R36UltraX 768P, `consoles/r36ultrax/`, separate Ultra config. |
| S03 | https://github.com/lcdyk0517/arkos4clone/blob/main/Changelog.md | Inspected: Ultra X support and retain original DTB; release notes at https://newreleases.io/project/github/lcdyk0517/arkos4clone/release/20260905 describe fixed refresh switching with panel compatibility caveat. Not proof of VRR. |
| S04 | https://github.com/ankitects/anki/blob/main/docs-site/developers/architecture.mdx | Inspected: Rust backend, Python bridge, Qt/web GUI, protobuf not public API. |
| S05 | https://github.com/ankitects/anki/blob/main/pylib/README.md | Inspected: headless library covers collection, scheduler, media, sync; AGPL-3.0-or-later. |
| S06 | https://www.qemu.org/docs/master/system/target-arm.html | Inspected search result: AArch64 system emulator supports subset of ARM boards; generic VM not exact SoC. |
| S07 | https://docs.kernel.org/gpu/drm-kms.html | Inspected: VRR connector/CRTC properties and panel limitations. |
| S08 | https://docs.kernel.org/admin-guide/blockdev/zram.html | Reference: zRAM setup/statistics. |
| S09 | https://docs.kernel.org/admin-guide/cgroup-v2.html | Reference: memory control and accounting. |
| S10 | https://docs.kernel.org/accounting/psi.html | Reference: pressure stall information. |
| S11 | https://docs.mesa3d.org/drivers/panfrost.html | Reference: GPU support; actual kernel/userspace pairing must be verified. |
| S12 | https://github.com/ankitects/anki | Reference: source, build instructions, license and release tags. |
| S13 | https://docs.ankiweb.net/ | Reference: user-visible scheduling, sync, templates, backup semantics. |
| S14 | https://doc.rust-lang.org/cargo/ | Reference: locked builds, workspace and target configuration. |
| S15 | https://tailscale.com/kb/1031/install-linux | Reference: Linux installation; actual kernel/network requirements verify. |
| S16 | https://www.sqlite.org/backup.html | Reference: consistent SQLite backups; prefer Anki supported API. |
| S17 | https://docs.kernel.org/power/runtime_pm.html | Reference: runtime PM. |
| S18 | https://github.com/AltraMayor/f3 | Reference: removable flash capacity validation; destructive modes only on disposable authorized media. |
| S19 | https://www.gnu.org/licenses/agpl-3.0.html | Reference: license review. |
| S20 | https://youtu.be/DuLdNZ2X-Sk | Owner-supplied teardown video, not inspected; excluded from phase. |

## Missing evidence / necessary acquisition
No actual device, stock image, exact firmware release binaries, DTB contents, NAS inventory, owner card templates or credentials available to handoff author. No source code checkout, VM execution, firmware flashing or performance measurements performed. Agents must retrieve upstream artifacts, inspect exact source and build dependencies, and verify hardware on arrival. Do not invent version numbers or exact pin maps. This package minimizes exploratory research but cannot replace upstream source, license text or physical evidence. Record every additional source with URL, date, revision/hash, relevant finding, applicability and confidence. Prefer primary upstream docs; distinguish regular Ultra from Ultra X and forks from canonical upstream.
