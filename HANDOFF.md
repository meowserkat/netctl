# netctl handoff

Written 2026-12-26 from the "Network Control" project chat. Reference docs are in
[README.md](README.md) (install, settings, source layout) and [CHANGELOG.md](CHANGELOG.md) (every
version, with known limitations). This file covers why things are the way they are, and what's left.

**Goal:** one self-hosted Rust app that controls network gear like Cisco DNA Center and shows it like LibreNMS.
**Repo:** `meowserkat/claude-projects` (private), folder `netctl/`. The other folders are separate apps.

## Current status

- **0.0.13 is on `main` and released** (2026-12-24). All netctl PRs (10, 11, 12, 16, 18, 22) are merged, and no netctl work is unmerged.
- 40 unit tests. CI also installs, signs in, updates and uninstalls on real Windows and Linux runners; it passed for 0.0.13.
- **Seen working on real gear:** SSH and SNMP to a Cisco C9200CX (after 0.0.4), and console commands reaching it.
- **Changed in response to real-gear reports, never confirmed fixed:**
  - Cisco "Main Switch" backup, which timed out on `enable` (0.0.4)
  - TP-Link SG2210XMP-M2 SSH login (0.0.5) and CPU/memory over SSH (0.0.6). It was later reported "reachable", but SNMP was timing out.
  - Proxmox VM list, with SSH used when the API token gets HTTP 403 (0.0.8 to 0.0.10)
- **Only tested in a simulated lab:** FortiGate, OPNsense, Omada controller, Aruba Instant, the 0.0.11 security and speed changes, and the 0.0.13 look. The Raspberry Pi build has never run on a Pi.

## Architecture decisions

| Decision | Why / what to keep in mind |
|---|---|
| Single Rust binary: axum, SQLite (bundled), dashboard embedded from `web/` | Nothing else to install. Rebuild after editing `web/`. |
| Dashboard is plain JS, CSS and SVG, with no framework or npm build | EvilCharts and BoardUI need React, so their look was rebuilt by hand (credits in `THIRD-PARTY.md`). |
| `Driver` trait per vendor, wrapped by `Node` (`src/drivers/mod.rs`) | `Node` merges vendor and SNMP data. Actions try vendor API, then SSH CLI, then SNMP SET; a driver returns `Unsupported` to pass one on. |
| SSH uses an interactive shell with a `Dialect` per CLI family (`src/ssh.rs`) | Sends CR, not LF (TP-Link ignores LF). Skips `enable` if the prompt is already `#`. Waits for the login banner to settle. |
| Device credentials are AES-256-GCM encrypted in `data/devices.toml` | Key is `data/master.key`, or derived from `NETCTL_MASTER_PASSWORD`. Losing or switching the key means re-entering credentials. Secrets never go back to the browser. |
| Changing a device's address requires re-entering its secrets | Stops saved passwords being sent to another host. Web input can't use `{ file }` or `{ env }` secrets, for the same reason. |
| SSH host keys pinned on first connect (`data/known_hosts.json`) | A changed key is refused until its entry is deleted. |
| Raw samples kept 30 days, hourly rollups 2 years | Gives long graphs with a small database. Latest results are also kept in memory for speed. |
| Backups live in SQLite; retention by count and by age | The newest is always kept. Partial configs are rejected, not saved. |
| One dashboard password, plain HTTP | Installers listen on this computer only by default. Use a TLS reverse proxy beyond that. |
| Repo stays private (Anthony's choice, 2026-12-22) | Downloads need a GitHub account invited to the repo. |

## Working rules

- Versions are 0.0.x. Every release gets a `CHANGELOG.md` entry.
- **Merging a new `version` in `Cargo.toml` to `main` publishes a release** through `.github/workflows/netctl-release.yml`. Update `Cargo.lock` too, because CI builds with `--locked`.
- Work on a branch and open a PR. Anthony merges.
- Never commit `netctl/data/` or `netctl/netctl.toml`. Both are gitignored; `data/` holds the encryption key and backups.

Run from source on Windows (PowerShell):

```powershell
cd E:\CLAUDE\claude-projects\netctl
cargo test
cargo run --release -- serve    # uses .\data
```

The installed version is a separate Windows service with its data in `C:\ProgramData\netctl\data`. If it is
using port 8080, stop it first (`Stop-Service netctl` in an administrator terminal).

## Next steps

1. **Check 0.0.13 on the real devices:** the Cisco backup, the TP-Link status page, the Proxmox VMs tab, and the new look. Fix what shows up.
2. **Take a fresh backup of every device.** Backups made before 0.0.11 could be incomplete.
3. Finish device-side setup, if not done: enable SNMP for the TP-Link switch in Omada (needed for its ports and graphs); give the Proxmox token PVEAuditor on `/`, or turn off Privilege Separation.
4. Audit log entries from before 0.0.11 may contain passwords typed in commands. Decide whether to clear them.

Known gaps, none requested yet: email/Slack alerts and editable thresholds, user accounts, built-in HTTPS,
renaming devices, creating or editing firewall rules, layouts saved on the server, a signed Windows
installer, and replacing `chrono` (unmaintained, RUSTSEC-2026-0543).
