# Pre-Arrival Tailscale ARM64 Engineering Plan (Phase 1 — `R15`, `T17`)

- **Status**: Pre-arrival architecture & packaging plan (ZERO devices enrolled in personal tailnet; ZERO auth keys accessed).
- **Binary & ABI**: Official Tailscale Linux `arm64` static Go binaries (`tailscale` + `tailscaled`) have zero `glibc` version dependency, supporting both kernel `4.4` and `5.10.252`.
- **Kernel `CONFIG_TUN` vs Userspace Networking**:
  - Primary path: kernel `/dev/net/tun` (`CONFIG_TUN=y/m`) + `nftables`/`iptables` (verify on delivered R36 Ultra X at G4).
  - Fallback path (if stock 4.4 kernel lacks TUN/netfilter): `tailscaled --tun=userspace-networking --socks5-server=127.0.0.1:1055 --outbound-http-proxy-listen=127.0.0.1:1055` for authenticated NAS HTTP/OTA/streaming traffic.
- **On-Demand Lifecycle & Zero Idle Overhead**:
  - Disabled at boot on battery (`BatterySaving` / `Balanced` profiles): **0 MiB RAM, 0 CPU wakeups** during offline study.
  - Started on demand via `systemd` when user triggers NAS sync, OTA check, or approved remote access; stopped cleanly after idle timeout or suspend.
- **Credential Protection**: `/var/lib/tailscale/tailscaled.state` stored with `chmod 600` on persistent `/data/net` (strictly outside Git and replaceable OTA slots).
