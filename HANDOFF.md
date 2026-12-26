# netctl handoff

Written 2026-12-26 from the "Network Control" project chat. Reference docs are in
[README.md](README.md) (install, settings, source layout) and [CHANGELOG.md](CHANGELOG.md) (every
version, with known limitations). This file covers why things are the way they are, and what's left.

**Goal:** one self-hosted Rust app that controls network gear like Cisco DNA Center and shows it like LibreNMS.
**Repo:** `meowserkat/claude-projects` (private), folder `netctl/`. The other folders are separate apps.

## Current status

- **0.0.14 is released** (2026-12-25) and installed. It has the fixes from checking 0.0.13 on the real devices (see the changelog).
- **0.0.15** adds the model, firmware and serial number of TP-Link switches, read over SSH when SNMP does the monitoring. Merging its PR releases it.
- 42 unit tests. CI also installs, signs in, updates and uninstalls on real Windows and Linux runners.
- **Seen working on real gear (2026-12-25, source build):**
  - Cisco C9200CX: SNMP, and a complete backup over SSH
  - TP-Link SG2210XMP-M2: SNMP status, ports and traffic, and a complete backup over SSH
  - Proxmox: API and SSH, all VMs listed, backup
  - OPNsense 26.7: API, firewall rules listed, backup
  - Omada EAP772: SNMP
- **Only tested in a simulated lab:** FortiGate, Omada controller, Aruba Instant, and turning OPNsense rules on or off. The Raspberry Pi build has never run on a Pi.
- **Not checked on 0.0.13's new look:** light mode, phone size, and graphs with history.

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

1. **Enter the new OPNsense API key in the installed netctl,** if not done. It keeps its own settings, separate from `netctl\data`.
2. **Take a fresh backup of every device in the installed netctl.** Backups made before 0.0.11 could be incomplete.
3. Audit log entries from before 0.0.11 may contain passwords typed in commands. Decide whether to clear them.

Known gaps, none requested yet: email/Slack alerts and editable thresholds, user accounts, built-in HTTPS,
renaming devices, creating or editing firewall rules, layouts saved on the server, a signed Windows
installer, and replacing `chrono` (unmaintained, RUSTSEC-2026-0543).
